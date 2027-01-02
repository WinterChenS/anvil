// Workspace / Plan / Browser and collaboration-audit panels for the trusted
// Anvi sidebar (ANVI-ARCH-06).
//
// Both panels read only the validated host snapshot (`anvi_ui_snapshot`). The
// workspace panel saves edits through the whitelisted `workspace.write` action
// (path-confined, bounded, audited by the host; the draft is kept when a save
// fails). Collaboration and audit rows are plain text — never HTML — and the
// action buttons reuse the existing `superbot_command` send/stop path and the
// existing approvals tab instead of bypassing them.

import { useCallback, useRef, useState } from 'react'
import type { Language, MessageKey } from '../../i18n/catalogue'
import Icon from '../../shell/Icon'
import {
  anviSubagentActive,
  anviSubagentActiveCount,
  anviSubagentStatus,
  anviUiError,
  emptyAnviUiPlan,
  emptyAnviUiPlanProgress,
  sendAnviUiCommand,
} from './anviClient'
export { anviSubagentActive, anviSubagentActiveCount, anviSubagentStatus } from './anviClient'
import type {
  AnviUiEvent,
  AnviUiFile,
  AnviUiSnapshot,
  AnviUiSubagent,
  AnviUiWorkspace,
} from './anviClient'
import type { AnviUiReadFailure } from './useAnviUi'
import {
  collabEventDetailRows,
  collabEventHeadline,
  collabEventSubline,
  collabKindIcon,
  collabKindKey,
} from './CollabEventCard'
import type { SuperbotCommand, SuperbotTask } from './client'

type Translate = (key: MessageKey, params?: Record<string, string | number>) => string

export type PanelCommand = (
  key: string,
  command: SuperbotCommand,
) => Promise<{ ok: true } | { ok: false; message: string }>

interface PanelBaseProps {
  snapshot: AnviUiSnapshot
  loading: boolean
  error: AnviUiReadFailure | null
  language: Language
  t: Translate
  onRefresh: () => void
}

const MAX_EDITOR_CHARS = 32 * 1024
const MAX_PANEL_EVENTS = 50
const MAX_PANEL_AUDIT = 50
const MAX_PANEL_ACTIONS = 12
const MAX_ERROR_CHARS = 200
const MAX_AGENT_TITLE_CHARS = 140
const MAX_AGENT_TEXT_CHARS = 280
const MAX_AGENT_TOOL_CHARS = 64
const MAX_PROCESS_ROWS = 6
const MAX_PROCESS_TEXT_CHARS = 220

const AGENT_STATUS_KEYS: Record<string, MessageKey> = {
  starting: 'superbot.agents.status.starting',
  running: 'superbot.agents.status.running',
  pending: 'superbot.agents.status.pending',
  completed: 'superbot.agents.status.completed',
  failed: 'superbot.agents.status.failed',
  stopped: 'superbot.agents.status.stopped',
  interrupted: 'superbot.agents.status.interrupted',
  cancelled: 'superbot.agents.status.cancelled',
  timed_out: 'superbot.agents.status.timed_out',
  unknown: 'superbot.agents.status.unknown',
}

const AGENT_ROLE_KEYS: Record<string, MessageKey> = {
  researcher: 'superbot.agents.role.researcher',
  worker: 'superbot.agents.role.worker',
}

const AGENT_ACTIVITY_KEYS: Record<string, MessageKey> = {
  working: 'superbot.agents.activity.working',
  waiting: 'superbot.agents.activity.waiting',
  thinking: 'superbot.agents.activity.thinking',
  idle: 'superbot.agents.activity.idle',
}

const PLAN_STEP_STATUS_KEYS: Record<string, MessageKey> = {
  todo: 'superbot.anvi.plan.step.todo',
  doing: 'superbot.anvi.plan.step.doing',
  done: 'superbot.anvi.plan.step.done',
  blocked: 'superbot.anvi.plan.step.blocked',
  skipped: 'superbot.anvi.plan.step.skipped',
}

const PLAN_STATUS_KEYS: Record<string, MessageKey> = {
  active: 'superbot.anvi.plan.status.active',
  done: 'superbot.anvi.plan.status.done',
  blocked: 'superbot.anvi.plan.status.blocked',
  paused: 'superbot.anvi.plan.status.paused',
}

const WORKSPACE_STATUS_KEYS: Record<string, MessageKey> = {
  active: 'superbot.anvi.workspace.status.active',
  archived: 'superbot.anvi.workspace.status.archived',
}

const SESSION_STATE_KEYS: Record<string, MessageKey> = {
  active: 'superbot.anvi.state.active',
  closed: 'superbot.anvi.state.closed',
}

const AUTH_STATE_KEYS: Record<string, MessageKey> = {
  none: 'superbot.anvi.auth.none',
  login_detected: 'superbot.anvi.auth.login_detected',
  verification_required: 'superbot.anvi.auth.verification_required',
}

const ACTIVATION_KEYS: Record<string, MessageKey> = {
  running: 'superbot.anvi.activation.running',
  waiting_supervisor: 'superbot.anvi.activation.waiting_supervisor',
  waiting_user: 'superbot.anvi.activation.waiting_user',
  waiting_approval: 'superbot.anvi.activation.waiting_approval',
  done: 'superbot.anvi.activation.done',
  blocked: 'superbot.anvi.activation.blocked',
  failed: 'superbot.anvi.activation.failed',
  stopped: 'superbot.anvi.activation.stopped',
}

const ACTION_KEYS: Record<string, MessageKey> = {
  ask_user_for_credentials: 'superbot.collab.action.ask_user_for_credentials',
  request_credential_update: 'superbot.collab.action.request_credential_update',
  request_user_take_over: 'superbot.collab.action.request_user_take_over',
  inject_saved_credential: 'superbot.collab.action.inject_saved_credential',
  supervisor_decision_required: 'superbot.collab.action.supervisor_decision_required',
  waiting_for_user: 'superbot.collab.action.waiting_for_user',
  question_pending: 'superbot.collab.action.question_pending',
  wait_timed_out: 'superbot.collab.action.wait_timed_out',
  activation_ended: 'superbot.collab.action.activation_ended',
}

const RISK_KEYS: Record<string, MessageKey> = {
  read: 'superbot.anvi.risk.read',
  write: 'superbot.anvi.risk.write',
  sensitive_write: 'superbot.anvi.risk.sensitive_write',
}

const DECISION_KEYS: Record<string, MessageKey> = {
  allow: 'superbot.anvi.decision.allow',
  require_approval: 'superbot.anvi.decision.require_approval',
  deny: 'superbot.anvi.decision.deny',
  replay: 'superbot.anvi.decision.replay',
}

function clip(text: string, max: number): string {
  return text.length <= max ? text : `${text.slice(0, max - 1)}…`
}

// Pi-native subagent tasks carry Pi tool statuses; map them onto the agent
// status vocabulary the sidebar badge and filters already understand.
const PI_TASK_STATUS_MAP: Record<string, string> = {
  running: 'running',
  queued: 'pending',
  awaiting_approval: 'pending',
  completed: 'completed',
  failed: 'failed',
  stopped: 'stopped',
  handoff: 'completed',
}

const PI_TASK_ACTIVE_STATUSES = new Set(['running', 'queued', 'awaiting_approval'])

export function piSubagentTaskStatus(task: SuperbotTask): string {
  return PI_TASK_STATUS_MAP[task.status] ?? 'unknown'
}

export function piSubagentTaskActive(task: SuperbotTask): boolean {
  return PI_TASK_ACTIVE_STATUSES.has(task.status)
}

/**
 * Pi subagent tasks are additive to the old `anvi_ui_snapshot.subagents` rows.
 * Drop any task whose id is already shown as an Anvi agent (and duplicate task
 * ids) so the combined count and list never double-report a run.
 */
export function uniquePiSubagentTasks(
  subagents: AnviUiSubagent[],
  piTasks: SuperbotTask[],
): SuperbotTask[] {
  const seen = new Set(subagents.map((agent) => agent.agentId))
  const rows: SuperbotTask[] = []
  for (const task of piTasks) {
    if (task.kind !== 'subagent' || seen.has(task.id)) continue
    seen.add(task.id)
    rows.push(task)
  }
  return rows
}

function formatMoment(value: number, language: Language): string {
  if (!Number.isFinite(value) || value <= 0) return ''
  const date = new Date(value)
  if (Number.isNaN(date.getTime())) return ''
  return date.toLocaleString(language, {
    month: 'short',
    day: 'numeric',
    hour: '2-digit',
    minute: '2-digit',
  })
}

function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) return ''
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`
}

function statusLabel(t: Translate, keys: Record<string, MessageKey>, raw: string): string {
  const key = keys[raw]
  return key ? t(key) : raw
}

function subagentStatusLabel(t: Translate, raw: string): string {
  const key = AGENT_STATUS_KEYS[raw]
  return key ? t(key) : t('superbot.agents.status.unknown')
}

interface SubagentProcessRow {
  seq: number
  label: string
  text: string
  at: number
}

/**
 * Process rows for one subagent come from the host-written `task_status`
 * events whose bounded payload marks `kind: "anvi_agent"` and the agent id.
 * Only status, goal and bounded result/error text are shown; raw internal ids
 * from message bodies are never rendered.
 */
function subagentProcessRows(
  agent: AnviUiSubagent,
  events: AnviUiEvent[],
  t: Translate,
): SubagentProcessRow[] {
  const rows: SubagentProcessRow[] = []
  for (const event of events) {
    const payload = event.payload
    if (payload.kind !== 'anvi_agent' || payload.agentId !== agent.agentId) continue
    const status = typeof payload.status === 'string' ? payload.status : ''
    const textSource = [payload.resultSummary, payload.error, payload.goalSummary].find(
      (value): value is string => typeof value === 'string' && value.trim() !== '',
    )
    rows.push({
      seq: event.seq,
      label: subagentStatusLabel(t, status || agent.state),
      text: clip(textSource ?? '', MAX_PROCESS_TEXT_CHARS),
      at: event.at,
    })
  }
  return rows.slice(-MAX_PROCESS_ROWS)
}

/** Bounded live progress lines from native model evidence; never raw output. */
function subagentProgressLines(agent: AnviUiSubagent, t: Translate): string[] {
  const progress = agent.progress
  if (!progress) return []
  const lines: string[] = []
  const counts: string[] = []
  if (progress.toolCount !== null) {
    counts.push(t('superbot.agents.progress.tools', { count: progress.toolCount }))
  }
  if (progress.turnCount !== null) {
    counts.push(t('superbot.agents.progress.turns', { count: progress.turnCount }))
  }
  const activityKey = progress.activityState ? AGENT_ACTIVITY_KEYS[progress.activityState] : undefined
  if (activityKey) counts.push(t(activityKey))
  if (counts.length > 0) lines.push(counts.join(' · '))
  if (progress.currentTool) {
    lines.push(
      t('superbot.agents.progress.currentTool', {
        tool: clip(progress.currentTool, MAX_AGENT_TOOL_CHARS),
      }),
    )
  }
  if (progress.recentTools.length > 0) {
    lines.push(
      t('superbot.agents.progress.recentTools', {
        tools: progress.recentTools
          .map((tool) => clip(tool, MAX_AGENT_TOOL_CHARS))
          .join(' · '),
      }),
    )
  }
  return lines
}

function PanelState({
  error,
  errorKey,
  loading,
  snapshot,
  onRefresh,
  t,
}: {
  error: AnviUiReadFailure | null
  errorKey: MessageKey
  loading: boolean
  snapshot: AnviUiSnapshot
  onRefresh: () => void
  t: Translate
}) {
  return (
    <>
      {error ? (
        <div className="sb-side-state sb-side-error" role="alert" data-testid="superbot-anvi-error">
          <span>
            {error.kind === 'host'
              ? t('superbot.hostUnavailable')
              : t(errorKey, { message: error.message })}
          </span>
          <button
            type="button"
            className="sb-btn sb-btn-sm"
            data-testid="superbot-anvi-retry"
            onClick={onRefresh}
          >
            {t('superbot.retry')}
          </button>
        </div>
      ) : null}
      {loading && snapshot.generatedAt === 0 && !error ? (
        <p className="sb-side-state" role="status" data-testid="superbot-anvi-loading">
          {t('superbot.anvi.loading')}
        </p>
      ) : null}
    </>
  )
}

interface EditorState {
  path: string
  draft: string
  original: string
  bytes: number
  truncated: boolean
}

function WorkspaceReady({
  snapshot,
  workspace,
  t,
  language,
  onRefresh,
}: {
  snapshot: AnviUiSnapshot
  workspace: AnviUiWorkspace
  t: Translate
  language: Language
  onRefresh: () => void
}) {
  const [editor, setEditor] = useState<EditorState | null>(null)
  const [readingPath, setReadingPath] = useState<string | null>(null)
  const [saving, setSaving] = useState(false)
  const [editorError, setEditorError] = useState<string | null>(null)
  const [savedPath, setSavedPath] = useState<string | null>(null)
  const busyRef = useRef(false)

  const openFile = useCallback(
    async (file: AnviUiFile) => {
      if (busyRef.current) return
      busyRef.current = true
      setReadingPath(file.path)
      setEditorError(null)
      setSavedPath(null)
      try {
        const result = await sendAnviUiCommand({ action: 'workspace.read', path: file.path })
        if (result.action !== 'workspace.read') return
        setEditor({
          path: result.path,
          draft: result.content,
          original: result.content,
          bytes: result.bytes,
          truncated: result.truncated,
        })
      } catch (cause) {
        setEditorError(anviUiError(cause))
      } finally {
        busyRef.current = false
        setReadingPath(null)
      }
    },
    [],
  )

  const save = useCallback(async () => {
    if (!editor || editor.truncated || busyRef.current) return
    if (editor.draft.length > MAX_EDITOR_CHARS) {
      setEditorError(t('superbot.anvi.editor.error', { message: t('superbot.anvi.editor.limit', { count: editor.draft.length, max: MAX_EDITOR_CHARS }) }))
      return
    }
    busyRef.current = true
    setSaving(true)
    setEditorError(null)
    try {
      const result = await sendAnviUiCommand({
        action: 'workspace.write',
        path: editor.path,
        content: editor.draft,
      })
      if (result.action !== 'workspace.write') return
      setEditor({
        ...editor,
        original: editor.draft,
        bytes: result.bytes,
        truncated: false,
      })
      setSavedPath(result.path)
      onRefresh()
    } catch (cause) {
      setEditorError(anviUiError(cause))
    } finally {
      busyRef.current = false
      setSaving(false)
    }
  }, [editor, onRefresh, t])

  const plan = workspace.plan ?? emptyAnviUiPlan()
  const progress = workspace.planProgress ?? emptyAnviUiPlanProgress()
  const files = snapshot.files
  const skills = workspace.skills

  return (
    <>
      <div className="sb-anvi-head" data-testid="superbot-anvi-workspace-head">
        <p className="sb-anvi-title">{workspace.title || t('superbot.anvi.workspace.id')}</p>
        <p className="sb-side-item-meta">
          <span>{workspace.id}</span>
          <span aria-hidden="true"> · </span>
          <span data-testid="superbot-anvi-workspace-status">
            {statusLabel(t, WORKSPACE_STATUS_KEYS, workspace.status)}
          </span>
        </p>
      </div>

      <section className="sb-anvi-section" data-testid="superbot-anvi-plan">
        <h3 className="sb-anvi-section-title">{t('superbot.anvi.plan.title')}</h3>
        {plan.goal || plan.steps.length > 0 ? (
          <>
            {plan.goal ? (
              <p className="sb-anvi-goal" data-testid="superbot-anvi-plan-goal">
                {plan.goal}
              </p>
            ) : null}
            <p className="sb-side-item-meta">
              <span data-testid="superbot-anvi-plan-status">
                {statusLabel(t, PLAN_STATUS_KEYS, plan.status)}
              </span>
              <span aria-hidden="true"> · </span>
              <span data-testid="superbot-anvi-plan-progress">
                {t('superbot.anvi.plan.progress', {
                  done: progress.done,
                  total: progress.total,
                  percent: progress.percent,
                })}
              </span>
            </p>
            <div
              className="sb-goal-progress-track"
              role="progressbar"
              aria-label={t('superbot.anvi.plan.title')}
              aria-valuemin={0}
              aria-valuemax={100}
              aria-valuenow={progress.percent}
              data-testid="superbot-anvi-plan-bar"
            >
              <span
                className="sb-goal-progress-fill"
                style={{ width: `${progress.percent}%` }}
              />
            </div>
            {plan.steps.length > 0 ? (
              <ul className="sb-anvi-plan-steps" data-testid="superbot-anvi-plan-steps">
                {plan.steps.map((step) => (
                  <li
                    key={step.id}
                    className="sb-anvi-plan-step"
                    data-status={step.status}
                    data-testid={`superbot-anvi-plan-step-${step.id}`}
                  >
                    <span className={`sb-anvi-step-badge is-${step.status}`}>
                      {statusLabel(t, PLAN_STEP_STATUS_KEYS, step.status)}
                    </span>
                    <span className="sb-anvi-step-copy">
                      <b>{step.title}</b>
                      {step.note ? <small>{step.note}</small> : null}
                    </span>
                  </li>
                ))}
              </ul>
            ) : null}
          </>
        ) : (
          <p className="sb-side-empty" data-testid="superbot-anvi-plan-empty">
            {t('superbot.anvi.plan.empty')}
          </p>
        )}
      </section>

      <section className="sb-anvi-section" data-testid="superbot-anvi-files">
        <div className="sb-anvi-section-head">
          <h3 className="sb-anvi-section-title">{t('superbot.anvi.files.title')}</h3>
          <span className="sb-anvi-count" data-testid="superbot-anvi-files-count">
            {t('superbot.anvi.files.count', { count: files.length })}
          </span>
        </div>
        {files.length === 0 ? (
          <p className="sb-side-empty" data-testid="superbot-anvi-files-empty">
            {t('superbot.anvi.files.empty')}
          </p>
        ) : (
          <ul className="sb-side-list" data-testid="superbot-anvi-file-list">
            {files.map((file, index) => (
              <li key={file.path} className="sb-anvi-file-row">
                <button
                  type="button"
                  className="sb-anvi-file"
                  data-testid={`superbot-anvi-file-${index}`}
                  data-path={file.path}
                  aria-label={t('superbot.anvi.files.open', { path: file.path })}
                  title={t('superbot.anvi.files.open', { path: file.path })}
                  disabled={readingPath !== null || saving}
                  aria-pressed={editor?.path === file.path}
                  onClick={() => void openFile(file)}
                >
                  <Icon name="file" size={12} />
                  <span className="sb-anvi-file-path">{file.path}</span>
                  <span className="sb-anvi-file-bytes">{formatBytes(file.bytes)}</span>
                </button>
              </li>
            ))}
          </ul>
        )}
        {readingPath ? (
          <p className="sb-side-state" role="status" data-testid="superbot-anvi-reading">
            {t('superbot.anvi.reading', { path: readingPath })}
          </p>
        ) : null}
        {editor ? (
          <div className="sb-anvi-editor" data-testid="superbot-anvi-editor-panel">
            <div className="sb-anvi-editor-head">
              <span className="sb-anvi-file-path">{editor.path}</span>
              <span className="sb-anvi-count">
                {t('superbot.anvi.editor.limit', {
                  count: editor.draft.length,
                  max: MAX_EDITOR_CHARS,
                })}
              </span>
            </div>
            {editor.truncated ? (
              <p
                className="sb-side-state sb-side-error"
                role="status"
                data-testid="superbot-anvi-editor-truncated"
              >
                {t('superbot.anvi.editor.truncated')}
              </p>
            ) : null}
            <textarea
              className="sb-memory-edit-text sb-anvi-editor-text"
              rows={6}
              value={editor.draft}
              maxLength={MAX_EDITOR_CHARS}
              disabled={saving || editor.truncated}
              aria-label={t('superbot.anvi.editor.label')}
              data-testid="superbot-anvi-editor"
              onChange={(event) =>
                setEditor({ ...editor, draft: event.target.value })
              }
            />
            {editorError ? (
              <div
                className="sb-side-state sb-side-error"
                role="alert"
                data-testid="superbot-anvi-editor-error"
              >
                <span>
                  {t('superbot.anvi.editor.error', {
                    message: clip(editorError, MAX_ERROR_CHARS),
                  })}
                </span>
              </div>
            ) : null}
            {savedPath && !editorError ? (
              <p className="sb-anvi-saved" role="status" data-testid="superbot-anvi-editor-saved">
                {t('superbot.anvi.editor.saved', { path: savedPath })}
              </p>
            ) : null}
            <div className="sb-memory-edit-actions">
              <button
                type="button"
                className="sb-btn sb-btn-sm sb-btn-primary"
                data-testid="superbot-anvi-save"
                disabled={saving || editor.truncated || editor.draft === editor.original}
                onClick={() => void save()}
              >
                <Icon name="check" size={12} />
                <span>{t(saving ? 'superbot.anvi.editor.saving' : 'superbot.anvi.editor.save')}</span>
              </button>
              <button
                type="button"
                className="sb-btn sb-btn-sm"
                data-testid="superbot-anvi-editor-close"
                disabled={saving}
                onClick={() => {
                  setEditor(null)
                  setEditorError(null)
                  setSavedPath(null)
                }}
              >
                {t('superbot.anvi.editor.close')}
              </button>
            </div>
          </div>
        ) : editorError && !editor ? (
          <div
            className="sb-side-state sb-side-error"
            role="alert"
            data-testid="superbot-anvi-editor-error"
          >
            <span>
              {t('superbot.anvi.editor.readError', {
                message: clip(editorError, MAX_ERROR_CHARS),
              })}
            </span>
          </div>
        ) : null}
      </section>

      {skills.length > 0 ? (
        <section className="sb-anvi-section" data-testid="superbot-anvi-skills">
          <h3 className="sb-anvi-section-title">{t('superbot.anvi.skills.title')}</h3>
          <ul className="sb-side-list">
            {skills.map((skill, index) => (
              <li
                key={`${skill.path}-${index}`}
                className="sb-anvi-skill"
                data-testid={`superbot-anvi-skill-${index}`}
              >
                <b>{skill.name}</b>
                <small>{skill.path}</small>
                {skill.description ? <span>{skill.description}</span> : null}
              </li>
            ))}
          </ul>
        </section>
      ) : null}

      {workspace.updatedAt > 0 ? (
        <p className="sb-side-note">
          {t('superbot.anvi.updated', { time: formatMoment(workspace.updatedAt, language) })}
        </p>
      ) : null}
    </>
  )
}

function BrowserSection({
  snapshot,
  t,
  canOpenBrowser,
  onOpenBrowser,
}: {
  snapshot: AnviUiSnapshot
  t: Translate
  canOpenBrowser: boolean
  onOpenBrowser?: () => void
}) {
  const browser = snapshot.browser
  return (
    <section className="sb-anvi-section" data-testid="superbot-anvi-browser">
      <div className="sb-anvi-section-head">
        <h3 className="sb-anvi-section-title">{t('superbot.anvi.browser.title')}</h3>
        {onOpenBrowser ? (
          <button
            type="button"
            className="sb-btn sb-btn-sm"
            data-testid="superbot-anvi-browser-open"
            disabled={!canOpenBrowser}
            aria-label={t('superbot.anvi.browser.open')}
            title={t('superbot.anvi.browser.open')}
            onClick={onOpenBrowser}
          >
            <Icon name="globe" size={12} />
            <span>{t('superbot.anvi.browser.open')}</span>
          </button>
        ) : null}
      </div>
      {browser === null ? (
        <p className="sb-side-empty" data-testid="superbot-anvi-browser-none">
          {t('superbot.anvi.browser.none')}
        </p>
      ) : (
        <dl className="sb-anvi-facts">
          <div className="sb-anvi-fact">
            <dt>{t('superbot.anvi.browser.session')}</dt>
            <dd data-testid="superbot-anvi-browser-session">{browser.sessionId}</dd>
          </div>
          <div className="sb-anvi-fact">
            <dt>{t('superbot.anvi.browser.tab')}</dt>
            <dd data-testid="superbot-anvi-browser-tab">
              {browser.tabId || t('superbot.anvi.session.none')}
            </dd>
          </div>
          <div className="sb-anvi-fact">
            <dt>{t('superbot.anvi.browser.page')}</dt>
            <dd data-testid="superbot-anvi-browser-url">
              {browser.url || t('superbot.anvi.session.none')}
            </dd>
          </div>
          <div className="sb-anvi-fact">
            <dt>{t('superbot.anvi.browser.state')}</dt>
            <dd data-testid="superbot-anvi-browser-state">
              {statusLabel(t, SESSION_STATE_KEYS, browser.state)}
            </dd>
          </div>
          <div className="sb-anvi-fact">
            <dt>{t('superbot.anvi.browser.activation')}</dt>
            <dd data-testid="superbot-anvi-browser-activation">
              {browser.activationStatus
                ? statusLabel(t, ACTIVATION_KEYS, browser.activationStatus)
                : t('superbot.anvi.session.none')}
            </dd>
          </div>
          <div className="sb-anvi-fact">
            <dt>{t('superbot.anvi.browser.auth')}</dt>
            <dd data-testid="superbot-anvi-browser-auth">
              {browser.authState
                ? statusLabel(t, AUTH_STATE_KEYS, browser.authState)
                : t('superbot.anvi.session.none')}
            </dd>
          </div>
        </dl>
      )}
    </section>
  )
}

export function AnviWorkspacePanel({
  snapshot,
  loading,
  error,
  language,
  t,
  onRefresh,
  canOpenBrowser,
  onOpenBrowser,
}: PanelBaseProps & {
  canOpenBrowser: boolean
  onOpenBrowser?: () => void
}) {
  const workspace = snapshot.workspace
  return (
    <div className="sb-side-panel sb-anvi-panel" data-testid="superbot-side-workspace">
      <PanelState
        error={error}
        errorKey="superbot.anvi.error"
        loading={loading}
        snapshot={snapshot}
        onRefresh={onRefresh}
        t={t}
      />
      {snapshot.workspaceError ? (
        <p className="sb-side-state sb-side-error" role="status" data-testid="superbot-anvi-workspace-error">
          {t('superbot.anvi.workspaceError', { code: snapshot.workspaceError })}
        </p>
      ) : null}
      {snapshot.initialized && workspace ? (
        <WorkspaceReady
          snapshot={snapshot}
          workspace={workspace}
          t={t}
          language={language}
          onRefresh={onRefresh}
        />
      ) : snapshot.initialized ? null : (
        <p className="sb-side-empty" data-testid="superbot-anvi-workspace-empty">
          {t('superbot.anvi.workspaceEmpty')}
        </p>
      )}
      {snapshot.truncated || snapshot.hasMore ? (
        <p className="sb-side-more" data-testid="superbot-anvi-truncated">
          {t('superbot.anvi.truncated')}
        </p>
      ) : null}
      {snapshot.initialized ? (
        <BrowserSection
          snapshot={snapshot}
          t={t}
          canOpenBrowser={canOpenBrowser}
          onOpenBrowser={onOpenBrowser}
        />
      ) : null}
    </div>
  )
}

function AuditReady({
  snapshot,
  language,
  t,
  onRefresh,
}: {
  snapshot: AnviUiSnapshot
  language: Language
  t: Translate
  onRefresh: () => void
}) {
  const events = [...snapshot.events].reverse()
  const shownEvents = events.slice(0, MAX_PANEL_EVENTS)
  const hiddenEvents = events.length - shownEvents.length
  const actions = snapshot.supervisorActions.slice(-MAX_PANEL_ACTIONS).reverse()
  const auditEntries = [...snapshot.audit].reverse()
  const shownAudit = auditEntries.slice(0, MAX_PANEL_AUDIT)
  const hiddenAudit = auditEntries.length - shownAudit.length
  return (
    <>
      <div className="sb-anvi-section-head">
        <h3 className="sb-anvi-section-title">{t('superbot.collab.title')}</h3>
        <button
          type="button"
          className="sb-btn sb-btn-sm"
          data-testid="superbot-anvi-refresh"
          aria-label={t('superbot.retry')}
          onClick={onRefresh}
        >
          <Icon name="refresh" size={12} />
          <span>{t('superbot.retry')}</span>
        </button>
      </div>

      {actions.length > 0 ? (
        <section className="sb-anvi-section" data-testid="superbot-anvi-actions">
          <h4 className="sb-anvi-section-title">{t('superbot.collab.actionsTitle')}</h4>
          <ul className="sb-anvi-action-list">
            {actions.map((action) => (
              <li
                key={`${action.seq}:${action.kind}`}
                className="sb-anvi-action-row"
                data-testid={`superbot-anvi-action-${action.seq}`}
                data-kind={action.kind}
              >
                <span className={`sb-anvi-step-badge is-${action.kind}`}>
                  {t(ACTION_KEYS[action.kind] ?? 'superbot.collab.action.other')}
                </span>
                <span className="sb-anvi-action-copy">
                  {clip(action.summary || action.kind, MAX_ERROR_CHARS)}
                </span>
              </li>
            ))}
          </ul>
        </section>
      ) : null}

      <section className="sb-anvi-section" data-testid="superbot-anvi-events">
        <h4 className="sb-anvi-section-title">{t('superbot.collab.eventsTitle')}</h4>
        {shownEvents.length === 0 ? (
          <p className="sb-side-empty" data-testid="superbot-anvi-events-empty">
            {t('superbot.collab.eventsEmpty')}
          </p>
        ) : (
          <ul className="sb-anvi-event-list">
            {shownEvents.map((event) => {
              const headline = collabEventHeadline(event, t)
              const subline = collabEventSubline(event)
              const details = collabEventDetailRows(event)
              const clock = formatMoment(event.at, language)
              return (
                <li
                  key={event.seq}
                  className="sb-anvi-event"
                  data-testid={`superbot-anvi-event-${event.seq}`}
                  data-kind={event.kind}
                  data-untrusted={event.untrusted ? 'true' : 'false'}
                >
                  <div className="sb-anvi-event-head">
                    <span className="sb-anvi-event-kind">
                      <Icon name={collabKindIcon(event.kind)} size={11} />
                      <span>{t(collabKindKey(event.kind))}</span>
                    </span>
                    {event.untrusted ? (
                      <span className="sb-collab-untrusted">{t('superbot.collab.untrusted')}</span>
                    ) : null}
                    <span className="sb-side-item-meta">
                      <span>{event.agent}</span>
                      {clock ? (
                        <>
                          <span aria-hidden="true"> · </span>
                          <time dateTime={new Date(event.at).toISOString()}>{clock}</time>
                        </>
                      ) : null}
                    </span>
                  </div>
                  <p className="sb-anvi-event-summary">{headline}</p>
                  {subline ? <p className="sb-side-item-meta">{subline}</p> : null}
                  {details.length > 0 ? (
                    <details className="sb-collab-detail">
                      <summary>{t('superbot.collab.detail')}</summary>
                      <dl className="sb-collab-detail-list">
                        {details.map((row, index) => (
                          <div key={`${row.key}-${index}`} className="sb-collab-detail-row">
                            <dt>{row.key}</dt>
                            <dd>{row.value}</dd>
                          </div>
                        ))}
                      </dl>
                    </details>
                  ) : null}
                </li>
              )
            })}
          </ul>
        )}
        {hiddenEvents > 0 ? (
          <p className="sb-side-more" data-testid="superbot-anvi-events-more">
            {t('superbot.collab.eventsMore', { count: hiddenEvents })}
          </p>
        ) : null}
      </section>

      <section className="sb-anvi-section" data-testid="superbot-anvi-audit-list">
        <h4 className="sb-anvi-section-title">{t('superbot.collab.auditTitle')}</h4>
        {shownAudit.length === 0 ? (
          <p className="sb-side-empty" data-testid="superbot-anvi-audit-empty">
            {t('superbot.collab.auditEmpty')}
          </p>
        ) : (
          <ul className="sb-anvi-audit-rows">
            {shownAudit.map((entry) => (
              <li
                key={entry.seq}
                className="sb-anvi-audit-row"
                data-testid={`superbot-anvi-audit-${entry.seq}`}
                data-decision={entry.decision}
                data-risk={entry.risk}
              >
                <div className="sb-anvi-event-head">
                  <span className="sb-anvi-audit-tool">{entry.tool}</span>
                  <span className={`sb-anvi-step-badge is-${entry.risk}`}>
                    {statusLabel(t, RISK_KEYS, entry.risk)}
                  </span>
                  <span className={`sb-anvi-step-badge is-${entry.decision}`}>
                    {statusLabel(t, DECISION_KEYS, entry.decision)}
                  </span>
                </div>
                <p className="sb-side-item-meta">
                  <span>{entry.agent}</span>
                  {entry.grantId ? (
                    <>
                      <span aria-hidden="true"> · </span>
                      <span data-testid={`superbot-anvi-audit-grant-${entry.seq}`}>
                        {t('superbot.anvi.audit.grant', { id: entry.grantId })}
                      </span>
                    </>
                  ) : null}
                  {entry.untrustedContext ? (
                    <>
                      <span aria-hidden="true"> · </span>
                      <span>{t('superbot.collab.untrusted')}</span>
                    </>
                  ) : null}
                </p>
                {entry.argsSummary ? (
                  <p className="sb-side-item-text">{entry.argsSummary}</p>
                ) : null}
                {entry.resultSummary ? (
                  <p className="sb-side-item-text">{entry.resultSummary}</p>
                ) : null}
              </li>
            ))}
          </ul>
        )}
        {hiddenAudit > 0 ? (
          <p className="sb-side-more" data-testid="superbot-anvi-audit-more">
            {t('superbot.collab.auditMore', { count: hiddenAudit })}
          </p>
        ) : null}
        {snapshot.auditSkipped > 0 ? (
          <p className="sb-side-more" data-testid="superbot-anvi-audit-skipped">
            {t('superbot.collab.auditSkipped', { count: snapshot.auditSkipped })}
          </p>
        ) : null}
      </section>

      {snapshot.truncated || snapshot.hasMore ? (
        <p className="sb-side-more" data-testid="superbot-anvi-truncated">
          {t('superbot.collab.truncated')}
        </p>
      ) : null}
    </>
  )
}

export function AnviAuditPanel({
  snapshot,
  loading,
  error,
  language,
  t,
  onRefresh,
  enabled,
  pendingApprovals,
  onOpenApprovals,
  onCommand,
}: PanelBaseProps & {
  enabled: boolean
  pendingApprovals: number
  onOpenApprovals: () => void
  onCommand: PanelCommand
}) {
  const [pending, setPending] = useState<Record<string, boolean>>({})
  const [actionError, setActionError] = useState<string | null>(null)
  const pendingRef = useRef<Set<string>>(new Set())

  const run = useCallback(
    async (key: string, command: SuperbotCommand) => {
      if (pendingRef.current.has(key)) return
      pendingRef.current.add(key)
      setPending((current) => ({ ...current, [key]: true }))
      setActionError(null)
      try {
        const result = await onCommand(key, command)
        if (!result.ok) setActionError(clip(result.message, MAX_ERROR_CHARS))
      } catch (cause) {
        setActionError(clip(anviUiError(cause), MAX_ERROR_CHARS))
      } finally {
        pendingRef.current.delete(key)
        setPending((current) => {
          const next = { ...current }
          delete next[key]
          return next
        })
      }
    },
    [onCommand],
  )

  const ready = snapshot.initialized
  return (
    <div className="sb-side-panel sb-anvi-panel" data-testid="superbot-side-audit">
      <PanelState
        error={error}
        errorKey="superbot.collab.error"
        loading={loading}
        snapshot={snapshot}
        onRefresh={onRefresh}
        t={t}
      />
      {actionError !== null ? (
        <div
          className="sb-side-state sb-side-error"
          role="alert"
          data-testid="superbot-anvi-action-error"
        >
          <span>
            {t('superbot.collab.actionError', {
              message: actionError || t('superbot.side.goals.unknownError'),
            })}
          </span>
        </div>
      ) : null}
      {!snapshot.initialized && snapshot.generatedAt > 0 ? (
        <p className="sb-side-empty" data-testid="superbot-anvi-events-empty">
          {t('superbot.collab.eventsEmpty')}
        </p>
      ) : null}
      {ready ? (
        <AuditReady snapshot={snapshot} language={language} t={t} onRefresh={onRefresh} />
      ) : null}
      <div className="sb-anvi-actions">
        <button
          type="button"
          className="sb-btn sb-btn-sm sb-btn-primary"
          data-testid="superbot-anvi-continue"
          disabled={!enabled || Boolean(pending['anvi:continue'])}
          aria-label={t('superbot.collab.continue')}
          title={t('superbot.collab.continue')}
          onClick={() =>
            void run('anvi:continue', {
              type: 'send',
              text: t('superbot.collab.continuePrompt'),
            })
          }
        >
          <Icon name="sparkle" size={12} />
          <span>{t('superbot.collab.continue')}</span>
        </button>
        <button
          type="button"
          className="sb-btn sb-btn-sm"
          data-testid="superbot-anvi-stop"
          disabled={!enabled || Boolean(pending['anvi:stop'])}
          aria-label={t('superbot.collab.stop')}
          title={t('superbot.collab.stop')}
          onClick={() => void run('anvi:stop', { type: 'stop' })}
        >
          <Icon name="stop" size={12} />
          <span>{t('superbot.collab.stop')}</span>
        </button>
        <button
          type="button"
          className="sb-btn sb-btn-sm sb-side-link"
          data-testid="superbot-anvi-open-approvals"
          onClick={onOpenApprovals}
        >
          <span>
            {pendingApprovals > 0
              ? t('superbot.collab.openApprovalsCount', { count: pendingApprovals })
              : t('superbot.collab.openApprovals')}
          </span>
          <Icon name="chevron" size={12} />
        </button>
      </div>
    </div>
  )
}

/**
 * Right-sidebar subagent process view: persisted `agents.json` rows merged
 * with the live native lifecycle status/progress from `anvi_ui_snapshot`
 * (`subagents`), plus the bounded `task_status` process rows from the same
 * snapshot's events. Older hosts without the field show an honest unavailable
 * state instead of crashing.
 */
export function AnviAgentsPanel({
  snapshot,
  loading,
  error,
  language,
  t,
  onRefresh,
  piTasks = [],
}: PanelBaseProps & { piTasks?: SuperbotTask[] }) {
  const subagents = snapshot.subagents
  const piRows = uniquePiSubagentTasks(subagents, piTasks)
  const activeCount =
    anviSubagentActiveCount(subagents) + piRows.filter(piSubagentTaskActive).length
  const totalCount = subagents.length + piRows.length
  const ordered = [...subagents].sort((left, right) => {
    const active = Number(anviSubagentActive(right)) - Number(anviSubagentActive(left))
    if (active !== 0) return active
    return right.updatedAt - left.updatedAt || right.createdAt - left.createdAt
  })
  return (
    <div className="sb-side-panel sb-anvi-panel" data-testid="superbot-side-agents">
      <PanelState
        error={error}
        errorKey="superbot.agents.error"
        loading={loading}
        snapshot={snapshot}
        onRefresh={onRefresh}
        t={t}
      />
      <div className="sb-anvi-section-head">
        <h3 className="sb-anvi-section-title">{t('superbot.side.tab.agents')}</h3>
        <button
          type="button"
          className="sb-btn sb-btn-sm"
          data-testid="superbot-agents-refresh"
          aria-label={t('superbot.retry')}
          onClick={onRefresh}
        >
          <Icon name="refresh" size={12} />
          <span>{t('superbot.retry')}</span>
        </button>
      </div>
      {!snapshot.subagentsAvailable &&
      piRows.length === 0 &&
      !error &&
      !(loading && snapshot.generatedAt === 0) ? (
        <p className="sb-side-empty" data-testid="superbot-agents-unavailable">
          {t('superbot.agents.unavailable')}
        </p>
      ) : null}
      {snapshot.subagentsAvailable || piRows.length > 0 ? (
        <>
          <p className="sb-side-summary" data-testid="superbot-agents-count">
            {t('superbot.agents.count', { active: activeCount, total: totalCount })}
          </p>
          {ordered.length === 0 && piRows.length === 0 ? (
            <p className="sb-side-empty" data-testid="superbot-agents-empty">
              {t('superbot.agents.empty')}
            </p>
          ) : (
            <ul className="sb-side-list" data-testid="superbot-agents-list">
              {ordered.map((agent) => {
                const status = anviSubagentStatus(agent)
                const active = anviSubagentActive(agent)
                const roleKey = AGENT_ROLE_KEYS[agent.role]
                const roleLabel = roleKey ? t(roleKey) : t('superbot.agents.role.other')
                const progressLines = subagentProgressLines(agent, t)
                const processRows = subagentProcessRows(agent, snapshot.events, t)
                const updated = formatMoment(agent.updatedAt, language)
                const title = clip(
                  agent.goalSummary.trim() || t('superbot.agents.untitled'),
                  MAX_AGENT_TITLE_CHARS,
                )
                return (
                  <li
                    key={agent.agentId}
                    className="sb-side-item sb-agent-row"
                    data-testid={`superbot-agent-${agent.agentId}`}
                    data-status={status}
                    data-active={active ? 'true' : 'false'}
                  >
                    <span className="sb-side-item-icon" aria-hidden="true">
                      <Icon name="bot" size={14} />
                    </span>
                    <div className="sb-side-item-copy">
                      <div className="sb-goal-head">
                        <p className="sb-side-item-title">{title}</p>
                        <span
                          className={`sb-goal-badge is-${status}`}
                          data-testid={`superbot-agent-status-${agent.agentId}`}
                        >
                          {subagentStatusLabel(t, status)}
                        </span>
                      </div>
                      <p
                        className="sb-side-item-meta"
                        data-testid={`superbot-agent-meta-${agent.agentId}`}
                      >
                        <span>{roleLabel}</span>
                        <span aria-hidden="true"> · </span>
                        <span>
                          {t('superbot.agents.nativeRole', { role: agent.nativeRole })}
                        </span>
                        {agent.model ? (
                          <>
                            <span aria-hidden="true"> · </span>
                            <span data-testid={`superbot-agent-model-${agent.agentId}`}>
                              {agent.model}
                            </span>
                          </>
                        ) : null}
                        {updated ? (
                          <>
                            <span aria-hidden="true"> · </span>
                            <time dateTime={new Date(agent.updatedAt).toISOString()}>
                              {t('superbot.agents.updated', { time: updated })}
                            </time>
                          </>
                        ) : null}
                      </p>
                      {progressLines.length > 0 ? (
                        <div
                          className="sb-agent-progress"
                          data-testid={`superbot-agent-progress-${agent.agentId}`}
                        >
                          {progressLines.map((line) => (
                            <p key={line} className="sb-side-item-meta">
                              {line}
                            </p>
                          ))}
                        </div>
                      ) : active ? (
                        <p
                          className="sb-side-item-meta"
                          data-testid={`superbot-agent-waiting-${agent.agentId}`}
                        >
                          {t('superbot.agents.progress.waiting')}
                        </p>
                      ) : null}
                      {agent.resultSummary ? (
                        <p
                          className="sb-side-item-text sb-agent-result"
                          data-testid={`superbot-agent-result-${agent.agentId}`}
                        >
                          {clip(agent.resultSummary, MAX_AGENT_TEXT_CHARS)}
                        </p>
                      ) : null}
                      {agent.error ? (
                        <p
                          className="sb-side-item-text sb-agent-error"
                          role="status"
                          data-testid={`superbot-agent-error-${agent.agentId}`}
                        >
                          {clip(agent.error, MAX_AGENT_TEXT_CHARS)}
                        </p>
                      ) : null}
                      {processRows.length > 0 ? (
                        <ol
                          className="sb-agent-process"
                          data-testid={`superbot-agent-process-${agent.agentId}`}
                        >
                          {processRows.map((row) => {
                            const clock = formatMoment(row.at, language)
                            return (
                              <li
                                key={row.seq}
                                className="sb-agent-process-row"
                                data-testid={`superbot-agent-event-${agent.agentId}-${row.seq}`}
                              >
                                <span className="sb-agent-process-label">{row.label}</span>
                                {row.text ? (
                                  <span className="sb-agent-process-text">{row.text}</span>
                                ) : null}
                                {clock ? (
                                  <time dateTime={new Date(row.at).toISOString()}>{clock}</time>
                                ) : null}
                              </li>
                            )
                          })}
                        </ol>
                      ) : null}
                    </div>
                  </li>
                )
              })}
              {piRows.map((task) => {
                const status = piSubagentTaskStatus(task)
                const active = piSubagentTaskActive(task)
                const title = clip(
                  task.title.trim() || t('superbot.agents.untitled'),
                  MAX_AGENT_TITLE_CHARS,
                )
                const detail = task.detail ? clip(task.detail, MAX_AGENT_TEXT_CHARS) : ''
                const createdAt =
                  typeof task.createdAt === 'number' &&
                  Number.isFinite(task.createdAt) &&
                  task.createdAt > 0
                    ? task.createdAt
                    : 0
                const updated = createdAt > 0 ? formatMoment(createdAt, language) : ''
                return (
                  <li
                    key={`pi-${task.id}`}
                    className="sb-side-item sb-agent-row"
                    data-testid={`superbot-pi-agent-${task.id}`}
                    data-status={status}
                    data-active={active ? 'true' : 'false'}
                  >
                    <span className="sb-side-item-icon" aria-hidden="true">
                      <Icon name="bot" size={14} />
                    </span>
                    <div className="sb-side-item-copy">
                      <div className="sb-goal-head">
                        <p className="sb-side-item-title">{title}</p>
                        <span
                          className={`sb-goal-badge is-${status}`}
                          data-testid={`superbot-pi-agent-status-${task.id}`}
                        >
                          {subagentStatusLabel(t, status)}
                        </span>
                      </div>
                      <p
                        className="sb-side-item-meta"
                        data-testid={`superbot-pi-agent-meta-${task.id}`}
                      >
                        <span>{t('superbot.agents.role.other')}</span>
                        {updated ? (
                          <>
                            <span aria-hidden="true"> · </span>
                            <time dateTime={new Date(createdAt).toISOString()}>
                              {t('superbot.agents.updated', { time: updated })}
                            </time>
                          </>
                        ) : null}
                      </p>
                      {detail ? (
                        <p
                          className="sb-side-item-text sb-agent-result"
                          data-testid={`superbot-pi-agent-detail-${task.id}`}
                        >
                          {detail}
                        </p>
                      ) : null}
                    </div>
                  </li>
                )
              })}
            </ul>
          )}
        </>
      ) : null}
    </div>
  )
}
