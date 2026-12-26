// Sub-agents, as the parent window shows them.
//
// A delegation is not something the parent said. Printing the child's reasoning,
// tool calls and answer inside the reply made one turn read as if it had
// stopped mid-sentence and started again — and with three children it buried
// the answer entirely. The rule now is:
//
// * the composer row carries one control with the counts — running, failed;
// * the transcript says nothing at all about the child;
// * the child's own transcript lives in a floating panel on the right, shaped
//   like the main conversation: task, reasoning, tool calls, answer.
//
// PI-SUBAGENT-06 adds layered evidence (requested vs upstream effective /
// resolved / host-observed model and thinking, never conflating them), honest
// sync/async mode badges taken from normalized data, and trusted-UI controls
// for host-owned native runs. Legacy rows and the old background-worker panel
// stay unchanged; sensitive body/prompt/output content is collapsed and bounded.

import { useEffect, useRef, useState } from 'react'
import type { RefObject } from 'react'
import type {
  AssistantObservationView,
  ChildModelEvidenceView,
  ModelEvidenceView,
  ModelValueView,
  ChildProgressView,
  NativeControlAction,
  NativeControlInput,
  NativeControlReceipt,
  NativeRunView,
  RailSubAgent,
  RailSubAgentStep,
  ReportedModelView,
  WorkerInfo,
} from '../../chat/client'
import type { LiveSubAgent } from '../../chat/useChatSession'
import { mergeModelEvidence } from '../../chat/useChatSession'
import { imageSrc } from '../../chat/image'
import type { MessageKey } from '../../i18n/catalogue'
import { useI18n } from '../../i18n/LanguageProvider'
import Icon from '../../shell/Icon'
import { Markdown } from './Markdown'

/** One agent, whichever side of the wire it came from. */
export interface SubAgentView {
  id: string
  name: string
  task: string
  model: string
  status: string
  step: number | null
  /** 1-based turn that delegated it; `0` when the turn is still starting. */
  turn: number
  runId: string
  steps: RailSubAgentStep[]
  result: string
  error: string
  /** Normalized explicit mode (`sync` | `async` | `unspecified`); empty when a legacy record never recorded one. */
  mode: string
  modeSource: string
  operation: string
  /** Native run id from the adapter payload, distinct from the turn `runId`. */
  nativeRunId: string
  toolCallId: string
  requestedModel?: ModelValueView
  requestedThinking?: ModelValueView
  modelEvidence?: ModelEvidenceView
  source: string
  terminalReason: string
  timedOut: boolean
  asyncReceipt: boolean
  progress?: ChildProgressView
}

export function isRunningStatus(status: string): boolean {
  return status === 'running' || status === 'pending' || status === 'waiting'
}

function fromRail(agent: RailSubAgent): SubAgentView {
  return {
    id: agent.id,
    name: agent.name,
    task: agent.task,
    model: agent.model,
    status: agent.status || 'running',
    step: agent.step ?? null,
    turn: agent.turn ?? 0,
    runId: agent.runId,
    steps: agent.steps ?? [],
    result: agent.result ?? '',
    error: agent.error ?? '',
    mode: agent.mode ?? '',
    modeSource: agent.modeSource ?? '',
    operation: agent.operation ?? '',
    nativeRunId: agent.nativeRunId ?? '',
    toolCallId: agent.toolCallId ?? '',
    requestedModel: agent.requestedModel,
    requestedThinking: agent.requestedThinking,
    modelEvidence: agent.modelEvidence,
    source: agent.source ?? '',
    terminalReason: agent.terminalReason ?? '',
    timedOut: agent.timedOut === true,
    asyncReceipt: agent.asyncReceipt === true,
    progress: agent.progress,
  }
}

export function subAgentFromLive(agent: LiveSubAgent): SubAgentView {
  return {
    id: agent.id,
    name: agent.name,
    task: agent.task,
    model: agent.model,
    status: agent.status,
    step: agent.step,
    turn: 0,
    runId: '',
    // The live card and the rail describe steps the same way; the live copy is
    // narrower only because it was built for rendering.
    steps: agent.steps as RailSubAgentStep[],
    result: agent.result,
    error: agent.error,
    mode: agent.mode ?? '',
    modeSource: agent.modeSource ?? '',
    operation: agent.operation ?? '',
    nativeRunId: agent.nativeRunId ?? '',
    toolCallId: agent.toolCallId ?? '',
    requestedModel: agent.requestedModel,
    requestedThinking: agent.requestedThinking,
    modelEvidence: agent.modelEvidence,
    source: agent.source ?? '',
    terminalReason: agent.terminalReason ?? '',
    timedOut: agent.timedOut === true,
    asyncReceipt: agent.asyncReceipt === true,
    progress: agent.progress,
  }
}

/**
 * Merge the stored list with the live one.
 *
 * The rail is the authority on which agents exist and which turn produced them;
 * the live stream is fresher for the agent that is still talking. Matching on
 * the runtime's id keeps them one row instead of two.
 */
export function mergeSubAgents(
  stored: RailSubAgent[] | undefined,
  live: LiveSubAgent[] | undefined,
): SubAgentView[] {
  const merged: SubAgentView[] = []
  const index = new Map<string, number>()
  for (const agent of stored ?? []) {
    index.set(agent.id, merged.length)
    merged.push(fromRail(agent))
  }
  for (const agent of live ?? []) {
    let position = index.get(agent.id)
    if (position === undefined && agent.nativeRunId) {
      // A late async notification arrives under the native run id after the
      // child was launched under its `call_id#0` identity. It continues that
      // row instead of adding an anonymous duplicate.
      const alternate = merged.findIndex((entry) => entry.nativeRunId === agent.nativeRunId)
      if (alternate >= 0) {
        position = alternate
        index.set(agent.id, position)
      }
    }
    if (position === undefined) {
      index.set(agent.id, merged.length)
      merged.push(subAgentFromLive(agent))
      continue
    }
    const current = merged[position]
    const next = subAgentFromLive(agent)
    merged[position] = {
      ...current,
      name: next.name || current.name,
      task: next.task || current.task,
      model: next.model || current.model,
      status: next.status || current.status,
      step: next.step ?? current.step,
      steps: next.steps.length > 0 ? next.steps : current.steps,
      result: next.result || current.result,
      error: next.error || current.error,
      mode: next.mode || current.mode,
      modeSource: next.modeSource || current.modeSource,
      operation: next.operation || current.operation,
      nativeRunId: next.nativeRunId || current.nativeRunId,
      toolCallId: next.toolCallId || current.toolCallId,
      requestedModel: next.requestedModel ?? current.requestedModel,
      requestedThinking: next.requestedThinking ?? current.requestedThinking,
      modelEvidence: mergeModelEvidence(current.modelEvidence, next.modelEvidence),
      source: next.source || current.source,
      terminalReason: next.terminalReason || current.terminalReason,
      timedOut: next.timedOut || current.timedOut,
      asyncReceipt: next.asyncReceipt || current.asyncReceipt,
      progress: next.progress ?? current.progress,
    }
  }
  // Chronological, with the unfinished ones first: a running child is the thing
  // the reader came to the button for, and a finished one keeps its place.
  return merged.sort((left, right) => {
    const leftLive = isRunningStatus(left.status) ? 0 : 1
    const rightLive = isRunningStatus(right.status) ? 0 : 1
    if (leftLive !== rightLive) return leftLive - rightLive
    return left.turn - right.turn || left.id.localeCompare(right.id)
  })
}

function counts(agents: SubAgentView[]): { running: number; failed: number } {
  let running = 0
  let failed = 0
  for (const agent of agents) {
    if (isRunningStatus(agent.status)) running += 1
    else if (agent.status === 'failed') failed += 1
  }
  return { running, failed }
}

/** Format a worker's running time the same way the old worker control did. */
function workerDuration(ms: number): string {
  const seconds = Math.max(0, Math.floor(ms / 1000))
  if (seconds < 60) return `${seconds}s`
  const minutes = Math.floor(seconds / 60)
  const rest = seconds % 60
  if (minutes < 60) return `${minutes}m ${rest}s`
  const hours = Math.floor(minutes / 60)
  return `${hours}h ${minutes % 60}m`
}

// ---------------------------------------------------------------------------
// Text / evidence helpers
// ---------------------------------------------------------------------------

type Translate = (key: MessageKey, params?: Record<string, string | number>) => string

const KNOWN_SOURCES = [
  'explicit_tool_arg',
  'explicit_task_arg',
  'explicit_inherit',
  'explicit_model_suffix',
  'role_default',
  'parent_inheritance',
  'upstream_requested',
  'upstream_result',
  'upstream_status',
  'upstream_resolved_model',
  'child_assistant_message',
  'child_session_assistant',
  'subagent_notify',
  'legacy_foreground_receipt',
  'foreground_receipt',
  'tool_receipt',
  'tool_receipt_async_dir',
  'binding',
  'host_binding',
  'runtime_event',
] as const

const SUPPORTED_STATUSES = [
  'pending',
  'running',
  'waiting',
  'completed',
  'failed',
  'interrupted',
  'cancelled',
  'timed_out',
  'unknown',
] as const

const COMPARISONS = ['match', 'mismatch', 'unknown'] as const
const EVIDENCE_STATUSES = ['unknown', 'requested_only', 'reported', 'changed', 'conflict'] as const

function clipText(value: string, limit: number): { text: string; truncated: boolean } {
  if (value.length <= limit) return { text: value, truncated: false }
  return { text: `${value.slice(0, limit)}…`, truncated: true }
}

function sourceLabel(t: Translate, source: string | undefined): string {
  const raw = (source ?? '').trim()
  if ((KNOWN_SOURCES as readonly string[]).includes(raw)) {
    return t(`chat.subagent.source.${raw}` as MessageKey)
  }
  const safe = /^[a-z0-9_.:-]{1,64}$/i.test(raw) ? raw : ''
  const unknown = t('chat.subagent.source.unknown')
  return safe && safe !== 'unknown' ? `${unknown} (${safe})` : unknown
}

function statusLabel(t: Translate, status: string): string {
  const key = (SUPPORTED_STATUSES as readonly string[]).includes(status) ? status : 'unknown'
  return t(`chat.subagent.status.${key}` as MessageKey)
}

function compareLabel(t: Translate, value: string | undefined): string {
  const key = value && (COMPARISONS as readonly string[]).includes(value) ? value : 'unknown'
  return t(`chat.subagent.compare.${key}` as MessageKey)
}

function evidenceStatusLabel(t: Translate, value: string | undefined): string {
  const key =
    value && (EVIDENCE_STATUSES as readonly string[]).includes(value) ? value : 'unknown'
  return t(`chat.subagent.evidenceStatus.${key}` as MessageKey)
}

function modeLabel(t: Translate, mode: string | undefined): string {
  if (mode === 'sync') return t('chat.activity.badge.sync')
  if (mode === 'async') return t('chat.activity.badge.async')
  return t('chat.activity.badge.modeUnspecified')
}

function normalizeMode(mode: string | undefined): 'sync' | 'async' | 'unspecified' {
  if (mode === 'sync' || mode === 'async') return mode
  return 'unspecified'
}

function reportedModelId(model: ReportedModelView | undefined): string {
  if (!model) return ''
  const provider = model.provider.trim()
  const id = model.model.trim()
  if (!id) return ''
  return provider ? `${provider}/${id}` : id
}

function modelValueText(t: Translate, value: ModelValueView | undefined): string {
  if (!value) return t('chat.subagent.model.unspecified')
  if (
    value.source === 'explicit_inherit' ||
    value.source === 'parent_inheritance' ||
    value.value === undefined
  ) {
    if (value.source === 'explicit_inherit' || value.source === 'parent_inheritance') {
      return t('chat.subagent.model.inherited')
    }
    return t('chat.subagent.model.unspecified')
  }
  return value.value
}

function thinkingValueText(t: Translate, value: ModelValueView | undefined): string {
  if (!value) return t('chat.subagent.model.unspecified')
  if (value.source === 'explicit_inherit' || value.source === 'parent_inheritance') {
    return t('chat.subagent.model.inherited')
  }
  return value.value ?? t('chat.subagent.model.unspecified')
}

function evidenceStatusOf(evidence: ModelEvidenceView | undefined): string | undefined {
  return evidence?.modelStatus ?? evidence?.status
}

/** The child row a sub-agent id (`call_1#0`) belongs to, when evidence has several. */
function childIndexOf(agentId: string): number | null {
  const match = /#(\d+)$/.exec(agentId)
  if (!match) return null
  const index = Number(match[1])
  return Number.isFinite(index) ? index : null
}

interface ResolvedEvidence {
  evidence?: ModelEvidenceView
  child?: ChildModelEvidenceView
  requestedModel?: ModelValueView
  requestedThinking?: ModelValueView
  effectiveModel?: ReportedModelView
  effectiveThinking?: ModelValueView
  resolvedModel?: ReportedModelView
  launchModel?: string
  launchThinking?: string
  observedAssistant: AssistantObservationView[]
  conflicts: string[]
  late: boolean
  status?: string
  requestedVsReported?: string
  thinkingVsRequested?: string
  progress?: ChildProgressView
}

function resolveEvidence(agent: SubAgentView, hostRun?: NativeRunView | null): ResolvedEvidence {
  const evidence = mergeModelEvidence(agent.modelEvidence, hostRun?.modelEvidence)
  const index = childIndexOf(agent.id)
  const child =
    (index !== null ? evidence?.children?.find((entry) => entry.index === index) : undefined) ??
    evidence?.children?.[0]
  const requestedModel =
    child?.requestedModel ??
    evidence?.requestedModel ??
    agent.requestedModel ??
    (!hostRun?.requested.model
      ? undefined
      : { value: hostRun.requested.model, source: 'binding' })
  const requestedThinking =
    child?.requestedThinking ??
    evidence?.requestedThinking ??
    agent.requestedThinking ??
    (!hostRun?.requested.thinking
      ? undefined
      : { value: hostRun.requested.thinking, source: 'binding' })
  const conflicts: string[] = []
  for (const entry of [...(evidence?.conflicts ?? []), ...(child?.conflicts ?? [])]) {
    if (!conflicts.includes(entry)) conflicts.push(entry)
  }
  return {
    evidence,
    child,
    requestedModel,
    requestedThinking,
    effectiveModel: child?.effectiveModel ?? evidence?.effectiveModel,
    effectiveThinking: child?.effectiveThinking ?? evidence?.effectiveThinking,
    resolvedModel: child?.resolvedModel ?? evidence?.resolvedModel,
    launchModel: child?.launchModel ?? evidence?.launchModel,
    launchThinking: child?.launchThinking ?? evidence?.launchThinking,
    observedAssistant: child?.observedAssistant ?? evidence?.observedAssistant ?? [],
    conflicts,
    late: Boolean(child?.late || evidence?.late),
    status: child?.status ?? evidenceStatusOf(evidence),
    requestedVsReported: child?.requestedVsReported,
    thinkingVsRequested: child?.thinkingVsRequested,
    progress: child?.progress ?? evidence?.children?.[0]?.progress ?? agent.progress,
  }
}

function statusSourceCode(agent: SubAgentView, hostRun?: NativeRunView | null): string {
  if (hostRun?.statusSource) return hostRun.statusSource
  if (agent.source) return agent.source
  if (agent.modeSource) return agent.modeSource
  return 'runtime_event'
}

/** Merge host-owned status over the runtime/live record without inventing values. */
function effectiveView(agent: SubAgentView, hostRun?: NativeRunView | null): SubAgentView {
  if (!hostRun) return agent
  return {
    ...agent,
    status: hostRun.state || agent.status,
    mode: hostRun.mode || agent.mode,
    modeSource: agent.modeSource || hostRun.statusSource,
    operation: hostRun.operation || agent.operation,
    nativeRunId: hostRun.runId || agent.nativeRunId,
    toolCallId: hostRun.toolCallId || agent.toolCallId,
    modelEvidence: mergeModelEvidence(agent.modelEvidence, hostRun.modelEvidence),
  }
}

export function matchNativeRun(agent: SubAgentView, runs: NativeRunView[] | undefined): NativeRunView | null {
  if (!runs || runs.length === 0) return null
  return (
    runs.find((run) => {
      if (agent.nativeRunId && run.runId === agent.nativeRunId) return true
      if (agent.toolCallId && (run.runId === agent.toolCallId || run.toolCallId === agent.toolCallId)) {
        return true
      }
      if (run.runId === agent.id) return true
      return false
    }) ?? null
  )
}

function viewFromNativeRun(run: NativeRunView): SubAgentView {
  return {
    id: run.runId,
    name: run.agents.join(', ') || run.runId,
    task: '',
    model: run.requested.model ?? '',
    status: run.state,
    step: null,
    turn: 0,
    runId: '',
    steps: [],
    result: '',
    error: '',
    mode: run.mode,
    modeSource: 'host_binding',
    operation: run.operation,
    nativeRunId: run.runId,
    toolCallId: run.toolCallId ?? '',
    requestedModel: run.modelEvidence?.requestedModel,
    requestedThinking: run.modelEvidence?.requestedThinking,
    modelEvidence: run.modelEvidence,
    source: run.statusSource,
    terminalReason: run.stateReason ?? '',
    timedOut: run.state === 'timed_out',
    asyncReceipt: run.mode === 'async',
    progress: run.modelEvidence?.children?.[0]?.progress,
  }
}

// ---------------------------------------------------------------------------
// Activity button + panel
// ---------------------------------------------------------------------------

export interface NativeControlProps {
  nativeRuns?: NativeRunView[]
  nativeBusy?: string | null
  nativeError?: string | null
  nativeReceipt?: NativeControlReceipt | null
  onNativeReattach?: (runId: string) => void
  onNativeControl?: (runId: string, action: NativeControlAction, input?: NativeControlInput) => void
}

export interface AgentActivityButtonProps extends NativeControlProps {
  agents: SubAgentView[]
  workers?: WorkerInfo[]
  open: boolean
  onToggle: () => void
  /** Optional panel wiring: when the caller passes handlers this control also
   * owns the popover, so the composer still renders exactly one control. */
  activeId?: string | null
  onOpen?: (id: string) => void
  onArchive?: (id: string) => void
  onArchiveCompleted?: (ids: string[]) => void
  onClose?: () => void
}

/**
 * The single control above the composer for both sub-agents and background
 * workers. A background worker is just an async child, so they share one
 * trigger and one panel; the row badge says which kind a row is.
 */
export function AgentActivityButton({
  agents,
  workers = [],
  open,
  onToggle,
  activeId = null,
  onOpen,
  onArchive,
  onArchiveCompleted,
  onClose,
  nativeRuns,
  nativeBusy,
  nativeError,
  nativeReceipt,
  onNativeReattach,
  onNativeControl,
}: AgentActivityButtonProps) {
  const { t } = useI18n()
  const triggerRef = useRef<HTMLButtonElement | null>(null)
  const popoverRef = useRef<HTMLDivElement | null>(null)
  const closeRef = useRef<() => void>(() => undefined)
  closeRef.current = onClose ?? onToggle
  // Pressing anywhere outside the trigger and its panel dismisses the panel.
  // The trigger is excluded so its own click toggles once instead of closing
  // on pointerdown and immediately reopening on click. Both pointerdown and
  // mousedown are watched in the capture phase (as the attachment drawer is)
  // because not every target delivers pointer events.
  useEffect(() => {
    if (!open) return
    const onOutside = (event: Event) => {
      const node = event.target as Node | null
      if (!node) return
      const path = typeof event.composedPath === 'function' ? event.composedPath() : []
      const trigger = triggerRef.current
      const popover = popoverRef.current
      if (trigger && (trigger.contains(node) || path.includes(trigger))) return
      if (popover && (popover.contains(node) || path.includes(popover))) return
      closeRef.current()
    }
    document.addEventListener('pointerdown', onOutside, true)
    document.addEventListener('mousedown', onOutside, true)
    return () => {
      document.removeEventListener('pointerdown', onOutside, true)
      document.removeEventListener('mousedown', onOutside, true)
    }
  }, [open])
  const runningWorkers = workers.filter((worker) => worker.status === 'running')
  const agentCounts = counts(agents)
  const running = agentCounts.running + runningWorkers.length
  const failed = agentCounts.failed
  const total = agents.length + runningWorkers.length
  if (total === 0 && (nativeRuns?.length ?? 0) === 0) return null
  return (
    <>
      <button
        type="button"
        className={`chat-subagent-trigger${open ? ' is-open' : ''}${failed > 0 ? ' has-failure' : ''}`}
        data-testid="chat-subagent-trigger"
        data-running={running}
        data-failed={failed}
        aria-expanded={open}
        aria-haspopup="dialog"
        aria-label={t('chat.activity.panel.title')}
        title={t('chat.activity.panel.title')}
        ref={triggerRef}
        onClick={onToggle}
      >
        {running > 0 ? (
          <span
            className="chat-subagent-trigger-icon is-loading"
            data-testid="chat-subagent-running-icon"
            aria-hidden="true"
          >
            <Icon name="loader" size={12} />
          </span>
        ) : (
          <Icon name="layers" size={12} />
        )}
        <span className="chat-subagent-trigger-name">
          {running > 0
            ? t('chat.subagent.buttonRunning', { count: running })
            : t('chat.subagent.button')}
        </span>
        {/* The total only says something when some agents are finished; while
            everything is running it just repeats the number beside it. */}
        {total > running + failed ? (
          <span className="chat-subagent-trigger-total">
            {t('chat.subagent.buttonTotal', { count: total })}
          </span>
        ) : null}
        {failed > 0 ? (
          <span className="chat-subagent-trigger-failed" data-testid="chat-subagent-failed">
            <Icon name="alert" size={10} />
            {t('chat.subagent.buttonFailed', { count: failed })}
          </span>
        ) : null}
      </button>
      {open ? (
        <SubAgentList
          agents={agents}
          workers={workers}
          activeId={activeId}
          onOpen={onOpen ?? (() => undefined)}
          onArchive={onArchive ?? (() => undefined)}
          onArchiveCompleted={onArchiveCompleted ?? (() => undefined)}
          onClose={onClose ?? onToggle}
          panelRef={popoverRef}
          nativeRuns={nativeRuns}
          nativeBusy={nativeBusy}
          nativeError={nativeError}
          nativeReceipt={nativeReceipt}
          onNativeReattach={onNativeReattach}
          onNativeControl={onNativeControl}
        />
      ) : null}
    </>
  )
}

/** Kept as the older spelling for callers and tests that already use it. */
export function SubAgentButton(props: AgentActivityButtonProps) {
  return <AgentActivityButton {...props} />
}

/** Deprecated standalone worker control; it now renders the unified control. */
export function BackgroundWorkerButton({ workers }: { workers: WorkerInfo[] }) {
  const [open, setOpen] = useState(false)
  return (
    <div className="chat-subagent-slot">
      <AgentActivityButton
        agents={[]}
        workers={workers}
        open={open}
        onToggle={() => setOpen((value) => !value)}
        onClose={() => setOpen(false)}
      />
    </div>
  )
}

/** The unified popover: visible sub-agents and running background workers. */
export function SubAgentList({
  agents,
  workers = [],
  activeId,
  onOpen,
  onArchive,
  onArchiveCompleted,
  onClose,
  panelRef,
  nativeRuns = [],
  nativeBusy = null,
  nativeError = null,
  nativeReceipt = null,
  onNativeReattach,
  onNativeControl,
}: {
  agents: SubAgentView[]
  workers?: WorkerInfo[]
  activeId: string | null
  onOpen: (id: string) => void
  onArchive: (id: string) => void
  onArchiveCompleted: (ids: string[]) => void
  onClose: () => void
  panelRef?: RefObject<HTMLDivElement | null>
} & NativeControlProps) {
  const { t } = useI18n()
  const finishedIds = agents
    .filter((agent) => !isRunningStatus(agent.status))
    .map((agent) => agent.id)
  const runningAgents = agents.filter((agent) => isRunningStatus(agent.status))
  const finishedAgents = agents.filter((agent) => !isRunningStatus(agent.status))
  const runningWorkers = workers.filter((worker) => worker.status === 'running')
  const matchedRunIds = new Set<string>()
  for (const agent of agents) {
    const run = matchNativeRun(agent, nativeRuns)
    if (run) matchedRunIds.add(run.runId)
  }
  const nativeOnlyRuns = nativeRuns.filter((run) => !matchedRunIds.has(run.runId))
  const hasContent =
    agents.length > 0 || runningWorkers.length > 0 || nativeOnlyRuns.length > 0
  return (
    <div
      ref={panelRef}
      className="chat-subagent-popover"
      data-testid="chat-subagent-popover"
      role="dialog"
      aria-label={t('chat.activity.panel.title')}
      onKeyDown={(event) => {
        if (event.key === 'Escape') {
          event.stopPropagation()
          onClose()
        }
      }}
    >
      <div className="chat-subagent-popover-head">
        <Icon name="layers" size={12} />
        <b>{t('chat.activity.panel.title')}</b>
        <button
          type="button"
          className="chat-iconbtn"
          aria-label={t('chat.activity.panel.close')}
          onClick={onClose}
        >
          <Icon name="x" size={12} />
        </button>
      </div>
      {finishedIds.length > 0 ? (
        <div className="chat-subagent-popover-actions">
          <button
            type="button"
            className="chat-subagent-archive-completed"
            data-testid="chat-subagent-archive-completed"
            onClick={() => onArchiveCompleted(finishedIds)}
          >
            <Icon name="archive" size={11} />
            {t('chat.subagent.panel.archiveCompleted')}
          </button>
        </div>
      ) : null}
      {!hasContent ? (
        <p className="chat-subagent-popover-empty">{t('chat.activity.panel.empty')}</p>
      ) : (
        <ul className="chat-subagent-list">
          {runningAgents.map((agent) => (
            <SubAgentRow
              key={agent.id}
              agent={agent}
              nativeRun={matchNativeRun(agent, nativeRuns)}
              activeId={activeId}
              onOpen={onOpen}
              onArchive={onArchive}
            />
          ))}
          {runningWorkers.map((worker) => (
            <li
              key={`worker:${worker.id}`}
              className="chat-subagent-item chat-worker-item"
              data-testid="chat-worker-item"
              data-worker={worker.id}
              data-kind="worker"
            >
              <span className="chat-subagent-dot is-live" data-status={worker.status} />
              <span className="chat-subagent-item-copy">
                <span className="chat-subagent-item-name">
                  <span
                    className="chat-subagent-item-tag is-worker"
                    data-testid="chat-activity-kind"
                  >
                    {t('chat.activity.badge.worker')}
                  </span>
                  <span className="chat-subagent-item-tag is-mode" data-testid="chat-activity-mode">
                    {t('chat.activity.badge.async')}
                  </span>
                  {worker.agent || 'worker'}
                  {worker.model ? <small>{worker.model}</small> : null}
                </span>
                <span className="chat-subagent-item-task">{worker.task}</span>
                <span className="chat-subagent-item-meta">
                  {t('chat.worker.elapsed', { duration: workerDuration(worker.elapsedMs) })}
                </span>
              </span>
            </li>
          ))}
          {finishedAgents.map((agent) => (
            <SubAgentRow
              key={agent.id}
              agent={agent}
              nativeRun={matchNativeRun(agent, nativeRuns)}
              activeId={activeId}
              onOpen={onOpen}
              onArchive={onArchive}
            />
          ))}
        </ul>
      )}
      {nativeOnlyRuns.length > 0 ? (
        <section className="chat-native-runs" data-testid="chat-native-runs">
          <div className="chat-native-runs-title">{t('chat.native.section.title')}</div>
          <ul className="chat-subagent-list">
            {nativeOnlyRuns.map((run) => (
              <NativeRunRow
                key={`native:${run.runId}`}
                run={run}
                busy={nativeBusy}
                error={nativeError}
                receipt={nativeReceipt}
                onReattach={onNativeReattach}
                onControl={onNativeControl}
              />
            ))}
          </ul>
        </section>
      ) : null}
    </div>
  )
}

function SubAgentRow({
  agent,
  nativeRun,
  activeId,
  onOpen,
  onArchive,
}: {
  agent: SubAgentView
  nativeRun?: NativeRunView | null
  activeId: string | null
  onOpen: (id: string) => void
  onArchive: (id: string) => void
}) {
  const { t } = useI18n()
  const view = effectiveView(agent, nativeRun)
  const live = isRunningStatus(view.status)
  const resolved = resolveEvidence(view, nativeRun)
  const mode = normalizeMode(view.mode)
  const source = statusSourceCode(view, nativeRun)
  const requested = modelValueText(t, resolved.requestedModel)
  const effective = resolved.effectiveModel
    ? reportedModelId(resolved.effectiveModel)
    : t('chat.subagent.model.unconfirmed')
  const statusText = statusLabel(t, view.status)
  return (
    <li
      className={`chat-subagent-item${agent.id === activeId ? ' is-active' : ''}`}
      data-kind="subagent"
      data-mode={mode}
      data-status-source={source}
    >
      <button
        type="button"
        className="chat-subagent-item-main"
        data-testid="chat-subagent-item"
        data-agent={agent.id}
        onClick={() => onOpen(agent.id)}
      >
        <span className={`chat-subagent-dot${live ? ' is-live' : ''}`} data-status={view.status} />
        <span className="chat-subagent-item-copy">
          <span className="chat-subagent-item-name">
            <span
              className="chat-subagent-item-tag is-subagent"
              data-testid="chat-activity-kind"
            >
              {t('chat.activity.badge.subagent')}
            </span>
            <span
              className="chat-subagent-item-tag is-mode"
              data-testid="chat-subagent-row-mode"
              data-mode={mode}
            >
              {modeLabel(t, mode)}
            </span>
            {view.name || t('chat.subagent.unnamed')}
            {view.step !== null ? (
              <small>{t('chat.subagent.step', { step: view.step })}</small>
            ) : null}
          </span>
          <span className="chat-subagent-item-task">{view.task || view.result || view.error}</span>
          <span
            className="chat-subagent-item-evidence"
            data-testid="chat-subagent-row-models"
            data-effective={resolved.effectiveModel ? 'reported' : 'unconfirmed'}
            data-model-status={resolved.status ?? 'unknown'}
            data-requested-source={resolved.requestedModel?.source ?? 'unknown'}
          >
            {t('chat.subagent.model.requested')}: {requested} ·{' '}
            {t('chat.subagent.model.effective')}: {effective}
          </span>
          <span className="chat-subagent-item-meta">
            {view.turn > 0 ? `${t('chat.subagent.panel.turn', { turn: view.turn })} · ` : ''}
            {statusText} · {sourceLabel(t, source)}
          </span>
        </span>
      </button>
      <button
        type="button"
        className="chat-subagent-item-archive"
        title={t('chat.subagent.panel.archive')}
        aria-label={t('chat.subagent.panel.archive')}
        onClick={() => onArchive(agent.id)}
      >
        <Icon name="archive" size={11} />
      </button>
    </li>
  )
}

function NativeRunRow({
  run,
  busy,
  error,
  receipt,
  onReattach,
  onControl,
}: {
  run: NativeRunView
  busy: string | null
  error: string | null
  receipt: NativeControlReceipt | null
  onReattach?: (runId: string) => void
  onControl?: (runId: string, action: NativeControlAction, input?: NativeControlInput) => void
}) {
  const { t } = useI18n()
  const view = viewFromNativeRun(run)
  const resolved = resolveEvidence(view, run)
  const mode = normalizeMode(run.mode)
  const requested = modelValueText(t, resolved.requestedModel)
  const effective = resolved.effectiveModel
    ? reportedModelId(resolved.effectiveModel)
    : t('chat.subagent.model.unconfirmed')
  return (
    <li
      className="chat-subagent-item chat-native-run-item"
      data-testid="chat-native-run"
      data-kind="native-run"
      data-run-id={run.runId}
      data-state={run.state}
      data-mode={mode}
    >
      <div className="chat-subagent-item-copy">
        <span className="chat-subagent-item-name">
          <span
            className="chat-subagent-item-tag is-subagent"
            data-testid="chat-activity-kind"
          >
            {t('chat.activity.badge.subagent')}
          </span>
          <span
            className="chat-subagent-item-tag is-mode"
            data-testid="chat-native-run-mode"
            data-mode={mode}
          >
            {modeLabel(t, mode)}
          </span>
          {run.agents.join(', ') || t('chat.subagent.unnamed')}
        </span>
        <span className="chat-subagent-item-evidence">
          {t('chat.subagent.model.requested')}: {requested} ·{' '}
          {t('chat.subagent.model.effective')}: {effective}
        </span>
        <span className="chat-subagent-item-meta">
          {t('chat.native.state')}: {statusLabel(t, run.state)} ·{' '}
          {sourceLabel(t, run.statusSource)}
        </span>
        <details className="chat-subagent-native-evidence">
          <summary>{t('chat.subagent.evidence.title')}</summary>
          <ModelEvidencePanel agent={view} hostRun={run} />
        </details>
        <NativeRunControls
          run={run}
          busy={busy}
          error={error}
          receipt={receipt}
          onReattach={onReattach}
          onControl={onControl}
        />
      </div>
    </li>
  )
}

// ---------------------------------------------------------------------------
// Native trusted-UI controls
// ---------------------------------------------------------------------------

const CONFIRM_MESSAGE: Record<string, MessageKey> = {
  stop: 'chat.native.confirm.stop',
  interrupt: 'chat.native.confirm.interrupt',
  resume: 'chat.native.confirm.resume',
  steer: 'chat.native.confirm.steer',
}

const CONTROL_LABEL: Record<string, MessageKey> = {
  stop: 'chat.native.control.stop',
  interrupt: 'chat.native.control.interrupt',
  resume: 'chat.native.control.resume',
  steer: 'chat.native.control.steer',
}

const STEER_MODE_LABEL: Record<string, MessageKey> = {
  steer: 'chat.native.steer.mode.steer',
  follow_up: 'chat.native.steer.mode.followUp',
  auto: 'chat.native.steer.mode.auto',
}

const DELIVERY_LABEL: Record<string, MessageKey> = {
  delivered: 'chat.native.receipt.delivered',
  queued: 'chat.native.receipt.queued',
  failed: 'chat.native.receipt.failed',
  pending: 'chat.native.receipt.pending',
  unknown: 'chat.native.receipt.unknown',
}

export function NativeRunControls({
  run,
  busy = null,
  error = null,
  receipt = null,
  onReattach,
  onControl,
}: {
  run: NativeRunView
  busy?: string | null
  error?: string | null
  receipt?: NativeControlReceipt | null
  onReattach?: (runId: string) => void
  onControl?: (runId: string, action: NativeControlAction, input?: NativeControlInput) => void
}) {
  const { t } = useI18n()
  const [confirming, setConfirming] = useState<NativeControlAction | null>(null)
  const [steerMode, setSteerMode] = useState('steer')
  const [steerMessage, setSteerMessage] = useState('')
  const [resumeMessage, setResumeMessage] = useState('')
  useEffect(() => {
    setConfirming(null)
    setSteerMessage('')
    setResumeMessage('')
  }, [run.runId])
  const runBusy =
    busy !== null &&
    (busy === `reattach:${run.runId}` || busy.startsWith(`${run.runId}:`))
  const supported = new Set(run.supportedControls)
  const actions: NativeControlAction[] = []
  if (supported.has('interrupt')) actions.push('interrupt')
  if (supported.has('stop')) actions.push('stop')
  if (supported.has('resume')) actions.push('resume')
  const steerEnabled = run.steerSupported === true
  const steerModes = run.steerModes && run.steerModes.length > 0 ? run.steerModes : ['steer', 'follow_up', 'auto']
  const needsResumeMessage = confirming === 'resume' && run.explicitResumeSupported === true
  const confirmDisabled =
    runBusy ||
    (confirming === 'steer' && steerMessage.trim() === '') ||
    (needsResumeMessage && resumeMessage.trim() === '')
  return (
    <div className="chat-native-controls" data-testid="chat-native-controls">
      <div className="chat-native-control-buttons">
        <button
          type="button"
          className="chat-btn chat-btn-sm"
          data-testid="chat-native-control-reattach"
          disabled={runBusy || !onReattach}
          onClick={() => onReattach?.(run.runId)}
        >
          {t('chat.native.control.reattach')}
        </button>
        {actions.map((action) => (
          <button
            key={action}
            type="button"
            className="chat-btn chat-btn-sm"
            data-testid={`chat-native-control-${action}`}
            disabled={runBusy || !onControl}
            onClick={() => setConfirming(action)}
          >
            {t(CONTROL_LABEL[action])}
          </button>
        ))}
        <button
          type="button"
          className="chat-btn chat-btn-sm"
          data-testid="chat-native-control-steer"
          data-supported={steerEnabled ? 'true' : 'false'}
          disabled={runBusy || !onControl || !steerEnabled}
          title={steerEnabled ? t('chat.native.steer.title') : t('chat.native.control.steerUnsupported')}
          aria-label={`${t('chat.native.control.steer')}: ${
            steerEnabled ? t('chat.native.steer.title') : t('chat.native.control.steerUnsupported')
          }`}
          onClick={() => {
            if (steerEnabled) setConfirming('steer')
          }}
        >
          {t('chat.native.control.steer')}
        </button>
      </div>
      {runBusy ? (
        <span className="chat-native-sending" data-testid="chat-native-sending">
          {t('chat.native.sending')}
        </span>
      ) : null}
      {confirming ? (
        <div className="chat-native-confirm" data-testid="chat-native-confirm" role="group">
          <span>{t(CONFIRM_MESSAGE[confirming] ?? 'chat.native.control.steerUnsupported')}</span>
          {confirming === 'steer' ? (
            <div className="chat-native-steer-fields">
              <label>
                {t('chat.native.steer.mode.label')}
                <select
                  data-testid="chat-native-steer-mode"
                  value={steerMode}
                  disabled={runBusy}
                  onChange={(event) => setSteerMode(event.target.value)}
                >
                  {steerModes.map((mode) => (
                    <option key={mode} value={mode}>
                      {t(STEER_MODE_LABEL[mode] ?? 'chat.native.steer.mode.steer')}
                    </option>
                  ))}
                </select>
              </label>
              <textarea
                data-testid="chat-native-steer-message"
                value={steerMessage}
                disabled={runBusy}
                placeholder={t('chat.native.steer.message.label')}
                onChange={(event) => setSteerMessage(event.target.value)}
              />
            </div>
          ) : null}
          {needsResumeMessage ? (
            <textarea
              data-testid="chat-native-resume-message"
              value={resumeMessage}
              disabled={runBusy}
              placeholder={t('chat.native.resume.message.label')}
              onChange={(event) => setResumeMessage(event.target.value)}
            />
          ) : null}
          <button
            type="button"
            className="chat-btn chat-btn-sm"
            data-testid="chat-native-confirm-cancel"
            onClick={() => setConfirming(null)}
          >
            {t('chat.native.control.cancel')}
          </button>
          <button
            type="button"
            className="chat-btn chat-btn-sm"
            data-testid="chat-native-confirm-ok"
            disabled={confirmDisabled}
            onClick={() => {
              const action = confirming
              setConfirming(null)
              if (!action) return
              if (action === 'steer') {
                const message = steerMessage.trim()
                if (message === '') return
                setSteerMessage('')
                onControl?.(run.runId, 'steer', { mode: steerMode, message })
                return
              }
              if (action === 'resume' && run.explicitResumeSupported === true) {
                const message = resumeMessage.trim()
                if (message === '') return
                setResumeMessage('')
                onControl?.(run.runId, 'resume', { message })
                return
              }
              onControl?.(run.runId, action)
            }}
          >
            {t('chat.native.control.confirm')}
          </button>
        </div>
      ) : null}
      {receipt && receipt.runId === run.runId ? (
        <div
          className="chat-native-receipt"
          data-testid="chat-native-receipt"
          data-phase={receipt.phase}
          data-started={String(receipt.started)}
          data-state={receipt.state}
          data-delivery={receipt.deliveryStatus ?? ''}
        >
          <b>{t('chat.native.receipt.title')}</b>{' '}
          {receipt.phase === 'planned'
            ? t('chat.native.receipt.planned')
            : t('chat.native.receipt.applied')}
          {receipt.steer ? (
            <div
              className="chat-native-steer-receipt"
              data-testid="chat-native-steer-receipt"
              data-delivery={receipt.steer.deliveryStatus}
            >
              {t('chat.native.receipt.delivery')}:{' '}
              {t(DELIVERY_LABEL[receipt.steer.deliveryStatus] ?? 'chat.native.receipt.unknown')} ·{' '}
              {t('chat.native.receipt.runtimeState', { state: receipt.steer.runtimeState })}{' '}
              <span data-testid="chat-native-receipt-not-compliance">
                {t('chat.native.receipt.notCompliance')}
              </span>
            </div>
          ) : null}
        </div>
      ) : null}
      {error ? (
        <div className="chat-native-error" data-testid="chat-native-error" role="alert">
          {t('chat.native.error', { message: error })}
        </div>
      ) : null}
    </div>
  )
}

// ---------------------------------------------------------------------------
// Evidence panel
// ---------------------------------------------------------------------------

function EvidenceValue({
  testId,
  label,
  value,
  source,
  data,
  hint,
}: {
  testId: string
  label: string
  value: string
  source?: string
  data?: Record<string, string>
  hint?: string
}) {
  return (
    <div className="chat-subagent-evidence-row" data-testid={testId} data-source={source ?? ''} {...data}>
      <span className="chat-subagent-evidence-label">{label}</span>
      <span className="chat-subagent-evidence-value">{value}</span>
      {source ? <small className="chat-subagent-evidence-source">{source}</small> : null}
      {hint ? <small className="chat-subagent-evidence-hint">{hint}</small> : null}
    </div>
  )
}

function ModelEvidencePanel({
  agent,
  hostRun,
}: {
  agent: SubAgentView
  hostRun?: NativeRunView | null
}) {
  const { t } = useI18n()
  const view = effectiveView(agent, hostRun)
  const resolved = resolveEvidence(view, hostRun)
  const mode = normalizeMode(view.mode)
  const statusSource = statusSourceCode(view, hostRun)
  const evidenceStatus = resolved.status ?? 'unknown'
  const effectiveSource = resolved.effectiveModel?.source
  const effectiveText = resolved.effectiveModel
    ? reportedModelId(resolved.effectiveModel)
    : t('chat.subagent.model.unconfirmed')
  const resolvedText = resolved.resolvedModel
    ? reportedModelId(resolved.resolvedModel)
    : t('chat.subagent.model.notReported')
  const requestedThinking = thinkingValueText(
    t,
    resolved.requestedThinking ?? { source: 'unknown' },
  )
  const effectiveThinking = resolved.effectiveThinking?.value
    ? resolved.effectiveThinking.value
    : t('chat.subagent.model.unconfirmed')
  const observed = resolved.observedAssistant
  return (
    <section
      className="chat-subagent-evidence"
      data-testid="chat-subagent-evidence"
      data-status={evidenceStatus}
      data-late={resolved.late ? 'true' : 'false'}
    >
      <div className="chat-subagent-evidence-row">
        <span className="chat-subagent-evidence-label">{t('chat.subagent.mode.label')}</span>
        <span data-testid="chat-subagent-evidence-mode" data-mode={mode}>
          {modeLabel(t, mode)}
        </span>
        <small>{sourceLabel(t, view.modeSource || (hostRun ? 'host_binding' : 'runtime_event'))}</small>
      </div>
      <EvidenceValue
        testId="chat-subagent-role"
        label={t('chat.subagent.role.label')}
        value={view.name || t('chat.subagent.unnamed')}
      />
      <EvidenceValue
        testId="chat-subagent-status-source"
        label={t('chat.subagent.statusSource')}
        value={sourceLabel(t, statusSource)}
      />
      {view.error || view.terminalReason ? (
        <EvidenceValue
          testId="chat-subagent-error-source"
          label={t('chat.subagent.errorSource')}
          value={sourceLabel(t, statusSource)}
          hint={view.terminalReason || undefined}
        />
      ) : null}
      <EvidenceValue
        testId="chat-subagent-requested-model"
        label={t('chat.subagent.model.requested')}
        value={modelValueText(t, resolved.requestedModel)}
        source={sourceLabel(t, resolved.requestedModel?.source ?? 'unknown')}
      />
      <EvidenceValue
        testId="chat-subagent-effective-model"
        label={t('chat.subagent.model.effective')}
        value={effectiveText}
        source={
          resolved.effectiveModel
            ? sourceLabel(t, effectiveSource)
            : t('chat.subagent.model.unconfirmed')
        }
        data={{ 'data-reported': resolved.effectiveModel ? 'true' : 'false' }}
      />
      <EvidenceValue
        testId="chat-subagent-resolved-model"
        label={t('chat.subagent.model.resolved')}
        value={resolvedText}
        source={
          resolved.resolvedModel
            ? sourceLabel(t, resolved.resolvedModel.source)
            : t('chat.subagent.model.notReported')
        }
      />
      <div
        className="chat-subagent-evidence-row chat-subagent-evidence-observed"
        data-testid="chat-subagent-observed-model"
        data-observed={observed.length > 0 ? 'true' : 'false'}
      >
        <span className="chat-subagent-evidence-label">
          {t('chat.subagent.model.observed')}
        </span>
        {observed.length === 0 ? (
          <span className="chat-subagent-evidence-value">
            {t('chat.subagent.model.unconfirmed')}
          </span>
        ) : (
          <ul className="chat-subagent-observed-list">
            {observed.slice(0, 8).map((row, index) => (
              <li key={`${row.provider}/${row.model}/${row.assistantTurn}/${row.source}/${index}`}>
                {t('chat.subagent.model.observedEntry', {
                  model: reportedModelId({
                    provider: row.provider,
                    model: row.model,
                    source: row.source,
                  }),
                  turn: row.assistantTurn,
                  source: sourceLabel(t, row.source),
                })}
                {row.thinking ? ` · ${row.thinking}` : ''}
              </li>
            ))}
          </ul>
        )}
      </div>
      {resolved.progress ? (
        <div className="chat-subagent-evidence-row" data-testid="chat-subagent-progress">
          <span className="chat-subagent-evidence-label">
            {t('chat.subagent.progress.label')}
          </span>
          <span>
            {resolved.progress.toolCount !== undefined
              ? `${t('chat.subagent.progress.tools', { count: resolved.progress.toolCount })} · `
              : ''}
            {resolved.progress.turnCount !== undefined
              ? `${t('chat.subagent.progress.turns', { count: resolved.progress.turnCount })} · `
              : ''}
            {resolved.progress.currentTool
              ? t('chat.subagent.progress.current', { tool: resolved.progress.currentTool })
              : ''}
            {resolved.progress.recentTools && resolved.progress.recentTools.length > 0
              ? ` · ${t('chat.subagent.progress.recent')}: ${resolved.progress.recentTools.join(', ')}`
              : ''}
          </span>
        </div>
      ) : null}
      <EvidenceValue
        testId="chat-subagent-requested-thinking"
        label={t('chat.subagent.thinking.requested')}
        value={requestedThinking}
        source={sourceLabel(t, resolved.requestedThinking?.source ?? 'unknown')}
      />
      <EvidenceValue
        testId="chat-subagent-effective-thinking"
        label={t('chat.subagent.thinking.effective')}
        value={effectiveThinking}
        source={
          resolved.effectiveThinking
            ? sourceLabel(t, resolved.effectiveThinking.source)
            : t('chat.subagent.model.unconfirmed')
        }
        data={{ 'data-reported': resolved.effectiveThinking?.value ? 'true' : 'false' }}
      />
      <div className="chat-subagent-evidence-row" data-testid="chat-subagent-comparison">
        <span className="chat-subagent-evidence-label">{t('chat.subagent.comparison.label')}</span>
        <span>
          {t('chat.subagent.comparison.requestedVsReported')}:{' '}
          {compareLabel(t, resolved.requestedVsReported)} ·{' '}
          {t('chat.subagent.comparison.thinkingVsRequested')}:{' '}
          {compareLabel(t, resolved.thinkingVsRequested)} · {t('chat.subagent.evidence.status')}:{' '}
          {evidenceStatusLabel(t, evidenceStatus)}
        </span>
      </div>
      {resolved.late ? (
        <div className="chat-subagent-evidence-late" data-testid="chat-subagent-late">
          {t('chat.subagent.evidence.late')}
        </div>
      ) : null}
      {resolved.conflicts.length > 0 ? (
        <div className="chat-subagent-evidence-row" data-testid="chat-subagent-conflicts">
          <span className="chat-subagent-evidence-label">
            {t('chat.subagent.evidence.conflicts')}
          </span>
          <ul>
            {resolved.conflicts.slice(0, 8).map((entry) => (
              <li key={entry}>{clipText(entry, 240).text}</li>
            ))}
          </ul>
        </div>
      ) : null}
    </section>
  )
}

// ---------------------------------------------------------------------------
// Child transcript pieces (bounded + collapsed)
// ---------------------------------------------------------------------------

const TOOL_OUTPUT_LIMIT = 2_000
const TEXT_LIMIT = 4_000
const TASK_LIMIT = 4_000
const RESULT_LIMIT = 4_000

function bounded(text: string, limit: number) {
  return clipText(text, limit)
}

/** One tool call in the child's transcript. */
function ToolStep({ step }: { step: RailSubAgentStep }) {
  const { t } = useI18n()
  const raw = typeof step.args === 'string' ? step.args : step.args == null ? '' : JSON.stringify(step.args)
  // `bash` is the common case and its arguments already are a command line:
  // showing `{"command":"ls -la"}` instead of `ls -la` is noise.
  const command = (() => {
    if (!raw.trim().startsWith('{')) return ''
    try {
      const parsed = JSON.parse(raw) as { command?: unknown }
      return typeof parsed.command === 'string' ? parsed.command : ''
    } catch {
      return ''
    }
  })()
  const summary = command || raw.replace(/\s+/g, ' ').slice(0, 160)
  const output =
    typeof step.output === 'string'
      ? step.output
      : step.output == null
        ? ''
        : JSON.stringify(step.output, null, 2)
  const boundedOutput = bounded(output, TOOL_OUTPUT_LIMIT)
  const tone = step.ok === true ? ' is-ok' : step.ok === false ? ' is-failed' : ' is-pending'
  return (
    <div
      className={`chat-subagent-tool${tone}`}
      data-ok={step.ok === null || step.ok === undefined ? 'pending' : String(step.ok)}
    >
      <div className="chat-subagent-tool-head">
        <span className="chat-subagent-tool-dot" aria-hidden="true" />
        <b>{step.name || 'tool'}</b>
        {summary ? <code title={summary}>{summary}</code> : null}
      </div>
      {output ? (
        <details className="chat-subagent-tool-output" data-testid="chat-subagent-tool-output">
          <summary>{t('chat.subagent.body.collapsed')}</summary>
          <pre>{boundedOutput.text}</pre>
          {boundedOutput.truncated ? (
            <p className="chat-subagent-truncated" data-testid="chat-subagent-truncated">
              {t('chat.subagent.truncated')}
            </p>
          ) : null}
        </details>
      ) : null}
    </div>
  )
}

/** The floating panel: one agent's own transcript, nothing else. */
export function SubAgentDrawer({
  agent,
  onClose,
  onArchive,
  onReturn,
  nativeRun = null,
  nativeBusy = null,
  nativeError = null,
  nativeReceipt = null,
  onNativeReattach,
  onNativeControl,
}: {
  agent: SubAgentView | null
  onClose: () => void
  onArchive: (id: string) => void
  /** Go back to the parent turn that delegated this child. */
  onReturn?: (runId: string, turn: number) => void
  nativeRun?: NativeRunView | null
  nativeBusy?: string | null
  nativeError?: string | null
  nativeReceipt?: NativeControlReceipt | null
  onNativeReattach?: (runId: string) => void
  onNativeControl?: (runId: string, action: NativeControlAction, input?: NativeControlInput) => void
}) {
  const { t } = useI18n()
  const body = useRef<HTMLDivElement | null>(null)
  const steps = agent?.steps.length ?? 0

  // A running child keeps appending; without this the reader stays parked at
  // the top of a transcript that has moved on.
  useEffect(() => {
    const node = body.current
    if (!node) return
    node.scrollTop = node.scrollHeight
  }, [steps, agent?.id])

  if (!agent) return null
  const view = effectiveView(agent, nativeRun)
  const live = isRunningStatus(view.status)
  const tools = view.steps.filter((step) => step.kind === 'tool').length
  const mode = normalizeMode(view.mode)
  const task = bounded(view.task, TASK_LIMIT)
  const result = bounded(view.result, RESULT_LIMIT)
  const runIdForControls = nativeRun?.runId ?? (view.nativeRunId || '')
  const hasNativeControls = Boolean(nativeRun || runIdForControls)
  const syntheticRun: NativeRunView | null =
    nativeRun ??
    (runIdForControls
      ? {
          runId: runIdForControls,
          toolCallId: view.toolCallId || undefined,
          mode: view.mode || 'unspecified',
          operation: view.operation || 'unspecified',
          agents: view.name ? [view.name] : [],
          requested: {},
          state: view.status,
          stateReason: view.terminalReason || undefined,
          requiresUserAction: false,
          createdAtMs: 0,
          hostDeadlineAtMs: 0,
          deadlineSource: 'unknown',
          hasParent: false,
          hasRunner: false,
          modelEvidence: view.modelEvidence,
          statusSource: statusSourceCode(view, nativeRun),
          supportedControls: [],
          steerSupported: false,
        }
      : null)
  return (
    <aside
      className="chat-subagent-drawer"
      data-testid="chat-subagent-drawer"
      data-agent={agent.id}
      data-status={view.status}
    >
      <header className="chat-subagent-drawer-head">
        <span className={`chat-subagent-dot${live ? ' is-live' : ''}`} data-status={view.status} />
        <div className="chat-subagent-drawer-title">
          <b>{view.name || t('chat.subagent.unnamed')}</b>
          <small>
            <span
              className="chat-subagent-item-tag is-mode"
              data-testid="chat-subagent-drawer-mode"
              data-mode={mode}
            >
              {modeLabel(t, mode)}
            </span>{' '}
            {statusLabel(t, view.status)}
            {view.turn > 0 ? ` · ${t('chat.subagent.panel.turn', { turn: view.turn })}` : ''}
            {tools > 0 ? ` · ${t('chat.subagent.tools', { count: tools })}` : ''}
          </small>
        </div>
        <button
          type="button"
          className="chat-iconbtn"
          data-testid="chat-subagent-archive"
          title={t('chat.subagent.panel.archive')}
          aria-label={t('chat.subagent.panel.archive')}
          onClick={() => onArchive(agent.id)}
        >
          <Icon name="archive" size={12} />
        </button>
        <button
          type="button"
          className="chat-iconbtn"
          data-testid="chat-subagent-drawer-close"
          aria-label={t('chat.subagent.panel.close')}
          onClick={onClose}
        >
          <Icon name="x" size={13} />
        </button>
      </header>

      <div className="chat-subagent-drawer-body" ref={body} data-testid="chat-subagent-drawer-body">
        <p className="chat-subagent-oneway" data-testid="chat-subagent-oneway">
          <Icon name="alert" size={11} />
          <span>{t('chat.subagent.oneWay')}</span>
          {agent.runId && agent.turn > 0 && onReturn ? (
            <button
              type="button"
              className="chat-subagent-return"
              data-testid="chat-subagent-return"
              onClick={() => onReturn(agent.runId, agent.turn)}
            >
              {t('chat.subagent.return')}
            </button>
          ) : null}
        </p>
        <ModelEvidencePanel agent={agent} hostRun={nativeRun} />
        {hasNativeControls && syntheticRun ? (
          <NativeRunControls
            run={syntheticRun}
            busy={nativeBusy}
            error={nativeError}
            receipt={nativeReceipt}
            onReattach={onNativeReattach || (() => undefined)}
            onControl={onNativeControl || (() => undefined)}
          />
        ) : null}
        {view.task ? (
          <details className="chat-subagent-brief" data-testid="chat-subagent-brief">
            <summary>
              {t('chat.subagent.task')} · {t('chat.subagent.body.collapsed')}
            </summary>
            <div className="chat-prose chat-markdown">
              <Markdown text={task.text} sources={0} onCite={() => undefined} />
            </div>
            {task.truncated ? (
              <p className="chat-subagent-truncated" data-testid="chat-subagent-truncated">
                {t('chat.subagent.truncated')}
              </p>
            ) : null}
          </details>
        ) : null}

        {view.steps.length === 0 ? (
          <p className="chat-subagent-empty" data-testid="chat-subagent-waiting">
            {live ? (
              <>
                <span className="chat-subagent-pulse" aria-hidden="true" />
                {t('chat.subagent.empty')}
              </>
            ) : (
              t('chat.subagent.emptyDone')
            )}
          </p>
        ) : (
          view.steps.map((step, index) => {
            if (step.kind === 'image' && step.image) {
              return (
                <figure
                  className="chat-subagent-image"
                  key={`${agent.id}-step-${index}`}
                  data-testid="chat-subagent-image"
                >
                  <img src={imageSrc(step.image)} alt={t('chat.tool.imageAlt')} />
                  <figcaption>
                    {t('chat.tool.imageCaption', { tool: view.name || 'agent' })}
                  </figcaption>
                </figure>
              )
            }
            if (step.kind === 'text') {
              const boundedStep = bounded(step.text ?? '', TEXT_LIMIT)
              if (step.channel === 'thinking') {
                return (
                  <details className="chat-subagent-think" key={`${agent.id}-step-${index}`}>
                    <summary>
                      <Icon name="brain" size={11} />
                      {t('chat.subagent.thinking')}
                      <span className="chat-subagent-think-size">
                        {t('chat.live.thinking', { count: (step.text ?? '').length })}
                      </span>
                    </summary>
                    <div className="chat-prose chat-markdown">
                      <Markdown text={boundedStep.text} sources={0} onCite={() => undefined} />
                    </div>
                    {boundedStep.truncated ? (
                      <p
                        className="chat-subagent-truncated"
                        data-testid="chat-subagent-truncated"
                      >
                        {t('chat.subagent.truncated')}
                      </p>
                    ) : null}
                  </details>
                )
              }
              return (
                <div
                  className="chat-prose chat-markdown chat-subagent-text"
                  key={`${agent.id}-step-${index}`}
                >
                  <Markdown text={boundedStep.text} sources={0} onCite={() => undefined} />
                  {boundedStep.truncated ? (
                    <p className="chat-subagent-truncated" data-testid="chat-subagent-truncated">
                      {t('chat.subagent.truncated')}
                    </p>
                  ) : null}
                </div>
              )
            }
            return <ToolStep key={`${agent.id}-step-${index}`} step={step} />
          })
        )}

        {view.error ? (
          <div className="chat-subagent-error-wrap">
            <p className="chat-subagent-error">{bounded(view.error, TOOL_OUTPUT_LIMIT).text}</p>
            <small data-testid="chat-subagent-inline-error-source">
              {t('chat.subagent.errorSource')}: {sourceLabel(t, statusSourceCode(view, nativeRun))}
            </small>
          </div>
        ) : null}
        {/* The steps already end with the child's last message; printing the
            final result again would show the same paragraph twice. It is the
            only content when the transcript never arrived. */}
        {view.result && !view.error && view.steps.length === 0 ? (
          <details className="chat-subagent-result" data-testid="chat-subagent-result">
            <summary>
              {t('chat.subagent.result')} · {t('chat.subagent.body.collapsed')}
            </summary>
            <div className="chat-prose chat-markdown">
              <Markdown text={result.text} sources={0} onCite={() => undefined} />
            </div>
            {result.truncated ? (
              <p className="chat-subagent-truncated" data-testid="chat-subagent-truncated">
                {t('chat.subagent.truncated')}
              </p>
            ) : null}
          </details>
        ) : null}
      </div>
    </aside>
  )
}
