// The chat page's live data path.
//
// One rule shapes this hook: **the ledger is the truth**. A send writes the
// user message, then every runtime event, then the final assistant message, so
// the UI never has to hold a conversation in memory. While a turn runs the hook
// polls the ledger and merges text deltas into a single streaming bubble; when
// the turn ends it reloads the session, which replaces the optimistic rows with
// the stored ones.

import { startTransition, useCallback, useEffect, useMemo, useRef, useState } from 'react'
import {
  CatalogUnavailable,
  deleteCatalogAgent,
  loadCatalog,
  refreshCatalog,
  syncCatalogRuntime,
  type CatalogAgent,
  type CatalogModel,
  type CatalogSnapshot,
} from '../catalog/client'
import { cacheUsable, readCachedSnapshot, writeCachedSnapshot } from '../catalog/cache'
import { onCatalogChanged } from '../catalog/notify'
import { isTauriHost, listenHost, RUN_STARTED_EVENT, type RunStartedPayload } from '../host/tauri'
import {
  abortTurn,
  answerExtensionUi,
  approveRequest,
  archiveSession,
  compactSession,
  deleteSession,
  describeSessionError,
  exportConversation,
  forkSession,
  latestSeq,
  latestSessionSeq,
  listContext,
  loadRail,
  listProjects,
  listSessions,
  loadSession,
  loadSessionEvents,
  openSession,
  pinSession,
  renameSession,
  sendTurn,
  SessionUnavailable,
  sessionContext,
  steerTurn,
  type ApprovalDecision,
  type ApprovalRequest,
  type ContextEntry,
  type ContextUsage,
  type CompactReport,
  type PiImage,
  type ContextRef,
  type ExportReport,
  type ResolvedRef,
  type PermissionMode,
  type ProjectSummary,
  type RailView,
  type SessionDetail,
  type SessionEvent,
  type SessionRun,
  type SessionSummary,
  type ThinkingLevel,
  type AssistantObservationView,
  type ChildModelEvidenceView,
  type ChildProgressView,
  type ModelEvidenceView,
  type ModelValueView,
  type ReportedModelView,
  type UiAnswer,
  type UiRequest,
} from './client'
import { contextTokens } from './usage'

/** How often the running turn re-reads the ledger. */
const POLL_INTERVAL_MS = 120

export type TurnFailureKind = 'failed' | 'error'

/** Why the last turn ended without a reply, for the page's state card. */
export interface TurnFailure {
  kind: TurnFailureKind
  message: string
  /**
   * The ledger run this failure belongs to. Keeps the live card and the
   * stored failure card from both rendering for the same run.
   */
  runId?: string
}

/** Failure carried by a terminal ledger row, or null when it ended cleanly or by a stop. */
function terminalFailureOf(event: SessionEvent | null): TurnFailure | null {
  if (!event) return null
  const payload = (event.payload ?? {}) as Record<string, unknown>
  const status = typeof payload.status === 'string' ? payload.status : 'completed'
  if (status !== 'failed') return null
  const raw = typeof payload.error === 'string' ? payload.error.trim() : ''
  return {
    kind: 'failed',
    message: raw !== '' ? raw : 'the turn failed',
    ...(event.runId ? { runId: event.runId } : {}),
  }
}

/** Whether a terminal ledger row records a user/runtime stop rather than a failure. */
function terminalIsStopped(event: SessionEvent | null): boolean {
  if (!event) return false
  const payload = (event.payload ?? {}) as Record<string, unknown>
  return event.kind === 'aborted' || payload.status === 'aborted'
}

export type ChatStatus = 'unavailable' | 'loading' | 'ready' | 'error'

/** A runtime reading tied to the session and bound model it measured. */
interface StoredContext {
  usage: ContextUsage
  sessionId: string
  modelId: string
}

export interface ModelChoice {
  runtimeId: string
  modelId: string
  displayName: string
  verified: boolean
  isDefault: boolean
  /** Reasoning levels this model accepts; empty means "nothing declared". */
  thinkingLevels: string[]
  /**
   * The window the catalog declares for this model, in tokens.
   *
   * `null` is "nobody said" (a catalog from before the field existed reads the
   * same way); the gauge must not borrow a saved agent's preset label for it.
   */
  contextWindow: number | null
}

/** A saved runtime+model binding. Picking one is picking a model plus two
 * decisions already made. */
export interface AgentChoice {
  id: string
  name: string
  avatar: string
  /** Stable identifier the user typed; this is what a session row remembers. */
  slug: string
  runtimeId: string
  modelId: string
  isDefault: boolean
  /** Preset window label from the saved agent (`400K`, `1M`, …). */
  contextWindow: string
}

/** One tool call and, when it finished, its result. */
export interface LiveTool {
  id: string
  name: string
  args: string
  ok: boolean | null
  output: string
  /** Pictures the tool returned; drawn where the tool ran. */
  images?: PiImage[]
  /** Elapsed wall time between call and result, when both timestamps are valid. */
  durationMs?: number | null
}

/** One piece of a delegated agent's own transcript, in order. */
export type SubAgentStep =
  | { kind: 'text'; text: string; channel: 'answer' | 'thinking' }
  | { kind: 'tool'; name: string; args: string; ok: boolean | null; output: string; images?: PiImage[] }
  | { kind: 'image'; image: PiImage }

export type SubAgentState =
  | 'pending'
  | 'running'
  | 'waiting'
  | 'completed'
  | 'failed'
  | 'interrupted'

/**
 * A delegated child agent, folded from its `sub_agent` events.
 *
 * One card per agent, not per event: a child reports its status, its streamed
 * answer, its tool calls and its final answer as separate rows, and this is
 * what puts them back together in the order they arrived.
 */
export interface LiveSubAgent {
  id: string
  name: string
  model: string
  task: string
  status: SubAgentState
  parentId: string
  step: number | null
  steps: SubAgentStep[]
  result: string
  error: string
  usage: Record<string, unknown> | null
  /** Normalized explicit mode (`sync` | `async` | `unspecified`); never inferred. */
  mode?: string
  modeSource?: string
  operation?: string
  nativeRunId?: string
  toolCallId?: string
  requestedModel?: ModelValueView
  requestedThinking?: ModelValueView
  modelEvidence?: ModelEvidenceView
  source?: string
  terminalReason?: string
  timedOut?: boolean
  asyncReceipt?: boolean
  progress?: ChildProgressView
}

export interface ChatSessionView {
  status: ChatStatus
  error: string | null
  models: ModelChoice[]
  model: ModelChoice | null
  chooseModel: (choice: ModelChoice) => void
  /** Saved bindings plus the derived default agent. */
  agents: AgentChoice[]
  deleteAgent: (id: string) => Promise<void>
  /** A manual rescan is in flight (the picker's spinning control). */
  syncing: boolean
  /** Re-scan the machine and rebuild the picker from the result. */
  syncModels: () => Promise<void>
  sessions: SessionSummary[]
  /** Directories the history panel groups the sessions by. */
  projects: ProjectSummary[]
  current: SessionDetail | null
  /** Text of the turn in flight, merged from text deltas. */
  /** Every event of the turn in flight, in ledger order. */
  turnEvents: SessionEvent[]
  /** The approval card waiting for an answer, if any. */
  pending: ApprovalRequest | null
  /** The right rail's four panes, re-read after every turn. */
  rail: RailView | null
  /** pi's own context-window estimate for the open session; null when unknown. */
  context: ContextUsage | null
  /**
   * A turn is being generated *for the conversation on screen*.
   *
   * Deliberately not "this page is streaming": switching conversations while a
   * turn runs must not hand that turn's bubble, stop button or spinner to the
   * conversation the reader opened.
   */
  running: boolean
  /** How many times the reader has changed conversation. */
  epoch: number
  /** Why the last turn ended without a reply; null while running or clean. */
  turnFailure: TurnFailure | null
  /** When the running turn started, for the visible waiting clock. */
  turnStartedAt: number | null
  /** Re-send the last prompt after a failure. */
  retry: () => Promise<string | null>
  select: (sessionId: string) => Promise<void>
  startNew: () => void
  send: (text: string, context?: ContextRef[]) => Promise<string | null>
  /**
   * Write a message into the turn that is streaming.
   *
   * Returns `false` when nothing was live to steer; the caller keeps the text.
   */
  steer: (text: string, context?: ContextRef[]) => Promise<boolean>
  /** Answer the pending approval card. */
  approve: (decision: ApprovalDecision) => Promise<boolean>
  /** Answer a question the runtime asked on its own; the run continues after. */
  answerUi: (request: UiRequest, answer: UiAnswer) => Promise<boolean>
  /** Files and directories the composer may reference in this project. */
  mention: (query: string) => Promise<ContextEntry[]>
  /** Write the conversation out; `overwrite` is the caller's explicit yes. */
  exportSession: (
    format: 'html' | 'markdown' | 'json',
    options?: { includeTools?: boolean; includeThinking?: boolean; overwrite?: boolean },
  ) => Promise<ExportReport>
  abort: () => Promise<boolean>
  refresh: () => Promise<void>
  rename: (sessionId: string, title: string) => Promise<void>
  setPinned: (sessionId: string, pinned: boolean) => Promise<void>
  setArchived: (sessionId: string, archived: boolean) => Promise<void>
  remove: (sessionId: string) => Promise<void>
  /** Branch a session at its last message and open the branch. */
  fork: (sessionId: string) => Promise<string | null>
  /** Compact the runtime's context and fold the ledger into one summary row. */
  compact: (sessionId: string, keepLast: number, instructions?: string) => Promise<CompactReport | null>
  /** Re-read pi's context estimate after an external change (e.g. compaction). */
  refreshContext: (sessionId: string, modelId?: string) => Promise<void>
  /** Record the model an existing session was just retargeted to. */
  applySessionModel: (sessionId: string, modelId: string) => void
}

/**
 * Runtimes whose models the composer may offer.
 *
 * `unauthenticated` is included on purpose. It means discovery could not *find*
 * a credential file it knows about — not that the runtime cannot authenticate.
 * pi resolves its own auth when it starts (`auth.json`, a provider `apiKey` in
 * `models.json`, or a provider env var), and a key stored through 设置 → 模型
 * lives in this app's database, which the adapter never reads. Filtering the
 * runtime out turned "installed, version readable, key present" into an empty
 * picker and the 「未启用模型」 panel: installed, visible, unusable.
 *
 * A runtime that is missing, orphaned, too old or failed its probe still has no
 * place here: those are the states where starting a turn cannot work.
 */
function usableRuntimeIds(snapshot: CatalogSnapshot): string[] {
  return snapshot.runtimes
    .filter((runtime) => runtime.status === 'available' || runtime.status === 'unauthenticated')
    .map((runtime) => runtime.runtimeId)
}

function toChoices(models: CatalogModel[], keep: string[]): ModelChoice[] {
  // Two filters, for two different reasons: the runtime has to be installed and
  // usable, and the user has to have turned the model on. Discovery finds every
  // model an installed runtime can reach, which is not a list anyone wants in a
  // chat picker.
  return models
    .filter((model) => keep.includes(model.runtimeId) && model.enabled)
    .sort((left, right) =>
      left.runtimeId === right.runtimeId
        ? left.modelId.localeCompare(right.modelId)
        : left.runtimeId.localeCompare(right.runtimeId),
    )
    .map((model) => ({
      runtimeId: model.runtimeId,
      modelId: model.modelId,
      displayName: model.displayName || model.modelId,
      verified: model.verified,
      isDefault: model.isDefault,
      // `?? []` keeps a catalog from before the sync readable: the composer
      // then offers the whole ladder, exactly as it did before this field.
      thinkingLevels: model.thinkingLevels ?? [],
      // Same rule for the window: only a real positive value is a window.
      contextWindow:
        typeof model.contextWindow === 'number' &&
        Number.isFinite(model.contextWindow) &&
        model.contextWindow > 0
          ? model.contextWindow
          : null,
    }))
}

function toAgentChoices(agents: CatalogAgent[] | undefined): AgentChoice[] {
  return (agents ?? []).map((agent) => ({
    id: agent.id,
    name: agent.name,
    avatar: agent.avatar,
    slug: agent.slug,
    runtimeId: agent.runtimeId,
    modelId: agent.modelId,
    isDefault: agent.isDefault,
    contextWindow: agent.contextWindow,
  }))
}

/** Prefer an explicit default, then a verified model, then anything. */
function pickModel(choices: ModelChoice[]): ModelChoice | null {
  return (
    choices.find((choice) => choice.isDefault) ??
    choices.find((choice) => choice.verified) ??
    choices[0] ??
    null
  )
}

/** The last approval request that has not been answered yet. */
function lastPendingApproval(events: SessionEvent[]): ApprovalRequest | null {
  const answered = new Set(
    events
      .filter((event) => event.kind === 'approval_resolved')
      .map((event) => String(event.payload.id ?? '')),
  )
  for (let index = events.length - 1; index >= 0; index -= 1) {
    const event = events[index]
    if (event.kind !== 'approval_request') continue
    const payload = event.payload as unknown as ApprovalRequest
    if (!payload || answered.has(payload.id)) return null
    return payload
  }
  return null
}

/**
 * One block of a turn, in the order the runtime produced it.
 *
 * The turn used to be rendered as three separate piles — all reasoning in one
 * disclosure, all answers in one bubble, all tool cards in one list at the end
 * of the thread — which is not what happened. A run reasons, calls a tool,
 * reads the result, reasons again; the transcript should say that. Grouping the
 * ledger into ordered parts is what makes that renderable.
 */
export type TurnPart =
  | { kind: 'thinking'; key: string; text: string }
  | { kind: 'tool'; key: string; tool: LiveTool }
  | { kind: 'agent'; key: string; agent: LiveSubAgent }
  /**
   * A message the reader injected while this turn was already running, with
   * the resolved context attachments that joined the turn with it.
   */
  | { kind: 'steer'; key: string; text: string; context?: ResolvedRef[] }
  /** A question the runtime asked on its own, and the answer it got. */
  | { kind: 'extension_ui'; key: string; request: UiRequest; answer: UiAnswer | null }
  | { kind: 'text'; key: string; text: string }
  /**
   * The runtime compacted its own context mid-turn (near the window, or after a
   * provider overflow). The row stays in the transcript so the answer that
   * follows reads with the fact that earlier context was summarised.
   */
  | {
      kind: 'compaction'
      key: string
      state: 'running' | 'done' | 'failed'
      /** `threshold` (near the window) or `overflow` (the provider refused). */
      reason: string
      tokensBefore: number | null
      tokensAfter: number | null
      error: string
    }

/** A child agent before any of its own events have arrived. */
function emptySubAgent(id: string): LiveSubAgent {
  return {
    id,
    name: '',
    model: '',
    task: '',
    status: 'running',
    parentId: '',
    step: null,
    steps: [],
    result: '',
    error: '',
    usage: null,
    mode: '',
    modeSource: '',
    operation: '',
    nativeRunId: '',
    toolCallId: '',
    source: '',
    terminalReason: '',
    timedOut: false,
    asyncReceipt: false,
  }
}

function asText(value: unknown): string {
  return typeof value === 'string' ? value : ''
}

function stringifyValue(value: unknown): string {
  if (value === null || value === undefined) return ''
  return typeof value === 'string' ? value : JSON.stringify(value)
}

/** Resolved context metadata carried by a steer event, when it has any. */
function resolvedContextOf(value: unknown): ResolvedRef[] | undefined {
  if (!Array.isArray(value)) return undefined
  const refs = value.filter(
    (entry): entry is ResolvedRef =>
      Boolean(entry) && typeof entry === 'object' && typeof (entry as { path?: unknown }).path === 'string',
  )
  return refs.length > 0 ? refs : undefined
}

/** Convert a snapshot's `steps` payload into the card's own vocabulary. */
/** Pictures on a payload, validated before they reach an `<img src>`. */
function imagesOf(item: Record<string, unknown>): PiImage[] {
  const raw = item.images
  if (!Array.isArray(raw)) return []
  return raw
    .filter((entry): entry is Record<string, unknown> => Boolean(entry) && typeof entry === 'object')
    .map((entry) => ({ data: asText(entry.data), mimeType: asText(entry.mimeType) || 'image/png' }))
    .filter((image) => image.data !== '')
}

function toSubAgentSteps(raw: unknown): SubAgentStep[] {
  if (!Array.isArray(raw)) return []
  const steps: SubAgentStep[] = []
  for (const entry of raw) {
    if (!entry || typeof entry !== 'object') continue
    const item = entry as Record<string, unknown>
    if (item.kind === 'text') {
      const text = asText(item.text)
      if (text === '') continue
      // The host marks a child's reasoning with `channel: "thinking"`; dropping
      // it would print reasoning and answer as one paragraph.
      const channel = item.channel === 'thinking' ? 'thinking' : 'answer'
      steps.push({ kind: 'text', text, channel })
      continue
    }
    if (item.kind === 'tool') {
      steps.push({
        kind: 'tool',
        name: asText(item.name) || 'tool',
        args: stringifyValue(item.args),
        ok: null,
        output: '',
        images: imagesOf(item),
      })
      continue
    }
    if (item.kind === 'image') {
      const image = item.image as PiImage | undefined
      if (image?.data) steps.push({ kind: 'image', image })
      continue
    }
    if (item.kind === 'tool_result') {
      const name = asText(item.name) || 'tool'
      const open = [...steps]
        .reverse()
        .find((step) => step.kind === 'tool' && step.ok === null && step.name === name)
      if (open && open.kind === 'tool') {
        open.ok = item.ok === true
        open.output = stringifyValue(item.output)
        open.images = imagesOf(item)
      } else {
        steps.push({
          kind: 'tool',
          name,
          args: '',
          ok: item.ok === true,
          output: stringifyValue(item.output),
          images: imagesOf(item),
        })
      }
    }
  }
  return steps
}

/**
 * Fold one `sub_agent` row into the agent's card.
 *
 * Two runtimes, two shapes, one card: codex streams increments (append text,
 * open a tool, close it), pi sends a cumulative snapshot and a `final` copy of
 * each answer. Handling both here keeps the renderer unaware of which runtime
 * produced the delegation.
 */
function clipped(value: string, limit = 240): string {
  return value.length > limit ? `${value.slice(0, limit)}…` : value
}

function asModelValue(value: unknown): ModelValueView | undefined {
  if (!value || typeof value !== 'object') return undefined
  const item = value as Record<string, unknown>
  const source = asText(item.source)
  if (source === '') return undefined
  const model: ModelValueView = { source: clipped(source, 80) }
  const raw = asText(item.raw)
  if (raw !== '') model.raw = clipped(raw, 200)
  const concrete = asText(item.value)
  if (concrete !== '') model.value = clipped(concrete, 200)
  return model
}

function asReportedModel(value: unknown): ReportedModelView | undefined {
  if (!value || typeof value !== 'object') return undefined
  const item = value as Record<string, unknown>
  const provider = asText(item.provider)
  const model = asText(item.model)
  const source = asText(item.source)
  if (source === '' || (provider === '' && model === '')) return undefined
  return {
    provider: clipped(provider, 120),
    model: clipped(model, 200),
    source: clipped(source, 80),
    ...(typeof item.observedAtMs === 'number' ? { observedAtMs: item.observedAtMs } : {}),
  }
}

function asAssistantObservation(value: unknown): AssistantObservationView | undefined {
  if (!value || typeof value !== 'object') return undefined
  const item = value as Record<string, unknown>
  const provider = asText(item.provider)
  const model = asText(item.model)
  const source = asText(item.source)
  if (source === '' || (provider === '' && model === '')) return undefined
  const row: AssistantObservationView = {
    provider: clipped(provider, 120),
    model: clipped(model, 200),
    source: clipped(source, 80),
    assistantTurn: typeof item.assistantTurn === 'number' ? item.assistantTurn : 0,
  }
  const thinking = asText(item.thinking)
  if (thinking !== '') row.thinking = clipped(thinking, 80)
  if (typeof item.observedAtMs === 'number') row.observedAtMs = item.observedAtMs
  if (item.firstObserved === true) row.firstObserved = true
  return row
}

function observationKey(row: AssistantObservationView): string {
  return [
    row.provider,
    row.model,
    row.thinking ?? '',
    row.assistantTurn,
    row.source,
    row.firstObserved ? 'first' : '',
  ].join('|')
}

function mergeUniqueStrings(base: string[] | undefined, next: string[] | undefined): string[] | undefined {
  const merged: string[] = []
  for (const entry of [...(base ?? []), ...(next ?? [])]) {
    const clippedEntry = clipped(entry, 240)
    if (!merged.includes(clippedEntry)) merged.push(clippedEntry)
  }
  return merged.length > 0 ? merged : undefined
}

function boundedCount(value: unknown): number | undefined {
  return typeof value === 'number' && Number.isFinite(value) && value >= 0
    ? Math.floor(value)
    : undefined
}

function asChildProgress(value: unknown): ChildProgressView | undefined {
  if (!value || typeof value !== 'object') return undefined
  const item = value as Record<string, unknown>
  const progress: ChildProgressView = {}
  const toolCount = boundedCount(item.toolCount)
  if (toolCount !== undefined) progress.toolCount = toolCount
  const turnCount = boundedCount(item.turnCount)
  if (turnCount !== undefined) progress.turnCount = turnCount
  const tokens = boundedCount(item.tokens)
  if (tokens !== undefined) progress.tokens = tokens
  const currentTool = asText(item.currentTool)
  if (currentTool !== '') progress.currentTool = clipped(currentTool, 64)
  const activityState = asText(item.activityState)
  if (activityState !== '') progress.activityState = clipped(activityState, 64)
  if (Array.isArray(item.recentTools)) {
    const rows = item.recentTools
      .filter((entry): entry is string => typeof entry === 'string' && entry.trim() !== '')
      .slice(-16)
      .map((entry) => clipped(entry.trim(), 64))
    if (rows.length > 0) progress.recentTools = rows
  }
  const observedAtMs = boundedCount(item.observedAtMs)
  if (observedAtMs !== undefined) progress.observedAtMs = observedAtMs
  return Object.keys(progress).length > 0 ? progress : undefined
}

function mergeChildEvidence(
  base: ChildModelEvidenceView,
  next: ChildModelEvidenceView,
): ChildModelEvidenceView {
  return {
    ...base,
    ...Object.fromEntries(
      Object.entries(next).filter(([, value]) => value !== undefined && value !== null),
    ),
    requestedModel: next.requestedModel?.source ? next.requestedModel : base.requestedModel,
    requestedThinking: next.requestedThinking?.source ? next.requestedThinking : base.requestedThinking,
    observedAssistant: mergeObservations(base.observedAssistant, next.observedAssistant),
    conflicts: mergeUniqueStrings(base.conflicts, next.conflicts),
    progress: next.progress ?? base.progress,
  }
}

function mergeObservations(
  base: AssistantObservationView[] | undefined,
  next: AssistantObservationView[] | undefined,
): AssistantObservationView[] | undefined {
  const rows: AssistantObservationView[] = []
  const keys = new Set<string>()
  for (const row of [...(base ?? []), ...(next ?? [])]) {
    const key = observationKey(row)
    if (keys.has(key)) continue
    keys.add(key)
    rows.push(row)
  }
  return rows.length > 0 ? rows.slice(0, 20) : undefined
}

export function mergeModelEvidence(
  base: ModelEvidenceView | undefined,
  next: ModelEvidenceView | undefined,
): ModelEvidenceView | undefined {
  if (!base) return next
  if (!next) return base
  const children: ChildModelEvidenceView[] = [...(base.children ?? [])]
  for (const child of next.children ?? []) {
    const position = children.findIndex((row) => row.index === child.index)
    if (position >= 0) children[position] = mergeChildEvidence(children[position], child)
    else children.push(child)
  }
  children.sort((left, right) => left.index - right.index)
  return {
    ...base,
    ...Object.fromEntries(
      Object.entries(next).filter(([, value]) => value !== undefined && value !== null),
    ),
    requestedModel: next.requestedModel?.source ? next.requestedModel : base.requestedModel,
    requestedThinking: next.requestedThinking?.source ? next.requestedThinking : base.requestedThinking,
    observedAssistant: mergeObservations(base.observedAssistant, next.observedAssistant),
    children: children.length > 0 ? children : undefined,
    conflicts: mergeUniqueStrings(base.conflicts, next.conflicts),
    lateObservations: mergeUniqueStrings(base.lateObservations, next.lateObservations),
  }
}

export function modelEvidenceOf(value: unknown): ModelEvidenceView | undefined {
  if (!value || typeof value !== 'object') return undefined
  const item = value as Record<string, unknown>
  const evidence: ModelEvidenceView = {}
  const requested = asModelValue(item.requestedModel)
  if (requested) evidence.requestedModel = requested
  const requestedThinking = asModelValue(item.requestedThinking)
  if (requestedThinking) evidence.requestedThinking = requestedThinking
  const effective = asReportedModel(item.effectiveModel)
  if (effective) evidence.effectiveModel = effective
  const effectiveThinking = asModelValue(item.effectiveThinking)
  if (effectiveThinking) evidence.effectiveThinking = effectiveThinking
  const resolved = asReportedModel(item.resolvedModel)
  if (resolved) evidence.resolvedModel = resolved
  const launch = asText(item.launchModel)
  if (launch !== '') evidence.launchModel = clipped(launch, 200)
  const launchThinking = asText(item.launchThinking)
  if (launchThinking !== '') evidence.launchThinking = clipped(launchThinking, 80)
  if (Array.isArray(item.observedAssistant)) {
    evidence.observedAssistant = item.observedAssistant
      .map(asAssistantObservation)
      .filter((row): row is AssistantObservationView => Boolean(row))
      .slice(0, 20)
  }
  const status = asText(item.modelStatus) || asText(item.status)
  if (status !== '') evidence.status = status
  if (typeof item.modelStatus === 'string' && item.modelStatus !== '') evidence.modelStatus = item.modelStatus
  if (Array.isArray(item.conflicts)) {
    evidence.conflicts = (item.conflicts as unknown[])
      .filter((entry): entry is string => typeof entry === 'string')
      .slice(0, 20)
      .map((entry) => clipped(entry, 240))
  }
  if (Array.isArray(item.lateObservations)) {
    evidence.lateObservations = (item.lateObservations as unknown[])
      .filter((entry): entry is string => typeof entry === 'string')
      .slice(0, 20)
      .map((entry) => clipped(entry, 240))
  }
  if (item.late === true) evidence.late = true
  if (Array.isArray(item.children)) {
    const children: ChildModelEvidenceView[] = []
    for (const entry of item.children as unknown[]) {
      if (!entry || typeof entry !== 'object') continue
      const child = entry as Record<string, unknown>
      const index = typeof child.index === 'number' ? child.index : children.length
      const requestedModel = asModelValue(child.requestedModel)
      const requestedThinking = asModelValue(child.requestedThinking)
      if (!requestedModel || !requestedThinking) continue
      const row: ChildModelEvidenceView = {
        index,
        requestedModel,
        requestedThinking,
      }
      const agent = asText(child.agent)
      if (agent !== '') row.agent = clipped(agent, 120)
      const childEffective = asReportedModel(child.effectiveModel)
      if (childEffective) row.effectiveModel = childEffective
      const childEffectiveThinking = asModelValue(child.effectiveThinking)
      if (childEffectiveThinking) row.effectiveThinking = childEffectiveThinking
      const childResolved = asReportedModel(child.resolvedModel)
      if (childResolved) row.resolvedModel = childResolved
      const childLaunch = asText(child.launchModel)
      if (childLaunch !== '') row.launchModel = clipped(childLaunch, 200)
      const childLaunchThinking = asText(child.launchThinking)
      if (childLaunchThinking !== '') row.launchThinking = clipped(childLaunchThinking, 80)
      if (Array.isArray(child.observedAssistant)) {
        row.observedAssistant = child.observedAssistant
          .map(asAssistantObservation)
          .filter((entry): entry is AssistantObservationView => Boolean(entry))
          .slice(0, 20)
      }
      if (Array.isArray(child.conflicts)) {
        row.conflicts = child.conflicts
          .filter((entry): entry is string => typeof entry === 'string')
          .slice(0, 20)
          .map((entry) => clipped(entry, 240))
      }
      if (child.late === true) row.late = true
      const requestedVsReported = asText(child.requestedVsReported)
      if (requestedVsReported !== '') row.requestedVsReported = requestedVsReported
      const thinkingVsRequested = asText(child.thinkingVsRequested)
      if (thinkingVsRequested !== '') row.thinkingVsRequested = thinkingVsRequested
      const childStatus = asText(child.status)
      if (childStatus !== '') row.status = childStatus
      const childProgress = asChildProgress(child.progress)
      if (childProgress) row.progress = childProgress
      children.push(row)
    }
    if (children.length > 0) evidence.children = children
  }
  return Object.keys(evidence).length > 0 ? evidence : undefined
}

function applySubAgentEvent(agent: LiveSubAgent, payload: Record<string, unknown>) {
  for (const [field, slot] of [
    ['mode', 'mode'],
    ['modeSource', 'modeSource'],
    ['operation', 'operation'],
    ['source', 'source'],
    ['terminalReason', 'terminalReason'],
    ['toolCallId', 'toolCallId'],
  ] as const) {
    const value = asText(payload[field])
    if (value !== '') agent[slot] = clipped(value, 160)
  }
  const nativeRun = asText(payload.runId)
  if (nativeRun !== '') agent.nativeRunId = clipped(nativeRun, 128)
  if (payload.notification === true) agent.source = agent.source || 'subagent_notify'
  if (payload.timedOut === true) agent.timedOut = true
  if (payload.asyncReceipt === true) agent.asyncReceipt = true
  const requestedModel = asModelValue(payload.requestedModel)
  if (requestedModel) agent.requestedModel = requestedModel
  const requestedThinking = asModelValue(payload.requestedThinking)
  if (requestedThinking) agent.requestedThinking = requestedThinking
  const evidence = modelEvidenceOf(payload.modelEvidence)
  if (evidence) agent.modelEvidence = mergeModelEvidence(agent.modelEvidence, evidence)
  const progress = asChildProgress(payload.progress)
  if (progress) agent.progress = progress
  const name = asText(payload.name)
  if (name !== '') agent.name = name
  const model = asText(payload.model)
  if (model !== '') agent.model = model
  const task = asText(payload.task)
  if (task !== '') agent.task = task
  const parent = asText(payload.parentId)
  if (parent !== '') agent.parentId = parent
  if (typeof payload.step === 'number') agent.step = payload.step
  const status = asText(payload.status)
  if (status !== '') agent.status = status as SubAgentState
  if (payload.usage && typeof payload.usage === 'object') {
    agent.usage = payload.usage as Record<string, unknown>
  }
  const result = asText(payload.result)
  if (result !== '') agent.result = result
  const error = asText(payload.error)
  if (error !== '') agent.error = error

  const channel: 'answer' | 'thinking' =
    asText(payload.channel) === 'thinking' ? 'thinking' : 'answer'
  const phase = asText(payload.phase)
  if (phase === 'text') {
    const text = asText(payload.text)
    if (text === '') return
    if (payload.final === true) {
      // The runtime sent the finished message after its deltas; replace the
      // tail so the answer is not printed twice.
      for (let index = agent.steps.length - 1; index >= 0; index -= 1) {
        const step = agent.steps[index]
        if (step.kind === 'text' && step.channel === channel) {
          agent.steps[index] = { kind: 'text', text, channel }
          return
        }
      }
    }
    const last = agent.steps[agent.steps.length - 1]
    if (last && last.kind === 'text' && last.channel === channel) {
      last.text += text
    } else {
      agent.steps.push({ kind: 'text', text, channel })
    }
    return
  }
  if (phase === 'tool') {
    const tool = (payload.tool ?? {}) as Record<string, unknown>
    agent.steps.push({
      kind: 'tool',
      name: asText(tool.name) || 'tool',
      args: stringifyValue(tool.args),
      ok: null,
      output: '',
    })
    return
  }
  if (phase === 'tool_result') {
    const tool = (payload.tool ?? {}) as Record<string, unknown>
    const name = asText(tool.name) || 'tool'
    const open = [...agent.steps]
      .reverse()
      .find((step) => step.kind === 'tool' && step.ok === null && step.name === name)
    if (open && open.kind === 'tool') {
      open.ok = tool.ok === true
      open.output = stringifyValue(tool.output)
    }
    return
  }
  if (phase === 'snapshot') {
    agent.steps = toSubAgentSteps(payload.steps)
  }
}

/**
 * The launched child an async observation continues, when its own id is
 * unknown to the live parts. The native receipt and the later notification
 * carry the run id (and the receipt its tool call); the started child lives
 * under `call_id#0`.
 */
function subAgentAliasId(payload: Record<string, unknown>, parts: TurnPart[]): string | null {
  const isAsyncObservation = payload.asyncReceipt === true || payload.notification === true
  if (!isAsyncObservation) return null
  const agentParts = parts.filter(
    (candidate): candidate is Extract<TurnPart, { kind: 'agent' }> => candidate.kind === 'agent',
  )
  const runId = asText(payload.runId)
  if (runId !== '') {
    const matches = agentParts.filter((candidate) => candidate.agent.nativeRunId === runId)
    if (matches.length === 1) return matches[0].agent.id
  }
  const toolCallId = asText(payload.toolCallId)
  if (toolCallId !== '') {
    const matches = agentParts.filter((candidate) => candidate.agent.toolCallId === toolCallId)
    if (matches.length === 1) return matches[0].agent.id
  }
  return null
}

/**
 * Fold a run's events into chronological parts.
 *
 * Every kind of output is a part, and each part ends where the runtime starts
 * doing something else: reasoning closes when the answer begins, the answer
 * closes when a tool call interrupts it, and a second burst of reasoning after
 * that call opens a new part. The transcript therefore reads in the order it
 * happened — thinking, tool, text, thinking, tool, text — instead of one
 * disclosure above a single block of prose with every tool card at the end.
 *
 * Consecutive deltas of the same kind merge into one part, so a streamed answer
 * is not one part per token. `tool_result` pairs with the most recent call that
 * has none yet, because adapters emit the two without a shared key.
 */
export function buildTurnParts(
  events: SessionEvent[],
  runId?: string,
  shownNotices?: Set<string>,
): TurnPart[] {
  // A standing notice is printed once per conversation, so the caller passes
  // what earlier turns already showed. On its own, one call still folds a
  // notice the runtime repeated inside a single turn.
  const shown = shownNotices ?? new Set<string>()
  const parts: TurnPart[] = []
  let reasoning = ''
  let reasoningKey = ''
  let answer = ''
  let answerKey = ''
  const flushReasoning = () => {
    if (reasoning.trim() !== '') {
      parts.push({ kind: 'thinking', key: reasoningKey, text: reasoning })
    }
    reasoning = ''
    reasoningKey = ''
  }
  const flushAnswer = () => {
    // Only whitespace between two steps is spacing, not an answer.
    if (answer.trim() !== '') {
      parts.push({ kind: 'text', key: answerKey, text: answer })
    }
    answer = ''
    answerKey = ''
  }

  const ordered = [...events].sort((left, right) => left.seq - right.seq)
  // Wall-clock start of each open call, keyed by its part key. Kept beside the
  // parts so the tool shape stays what the transcript renders.
  const toolStartedAt = new Map<string, number | null>()
  for (const event of ordered) {
    if (runId !== undefined && event.runId !== runId) continue
    if (event.kind === 'thinking') {
      const delta = event.payload.delta
      if (typeof delta !== 'string' || delta === '') continue
      // Reasoning that follows an answer starts a new block above it.
      flushAnswer()
      if (reasoningKey === '') reasoningKey = `${event.runId}:${event.seq}`
      reasoning += delta
      continue
    }
    if (event.kind === 'text_delta') {
      const delta = event.payload.delta
      if (typeof delta !== 'string' || delta === '') continue
      flushReasoning()
      if (answerKey === '') answerKey = `${event.runId}:${event.seq}`
      answer += delta
      continue
    }
    if (event.kind === 'tool_call') {
      flushReasoning()
      flushAnswer()
      const args = event.payload.args ?? event.payload.command ?? ''
      const key = `${event.runId}:${event.seq}`
      const startedAt = Date.parse(event.at)
      toolStartedAt.set(key, Number.isFinite(startedAt) ? startedAt : null)
      parts.push({
        kind: 'tool',
        key,
        tool: {
          id: key,
          name: String(event.payload.tool ?? 'tool'),
          args: typeof args === 'string' ? args : JSON.stringify(args),
          ok: null,
          output: '',
          images: [],
          durationMs: null,
        },
      })
      continue
    }
    if (event.kind === 'tool_result') {
      const open = [...parts].reverse().find((part) => part.kind === 'tool' && part.tool.ok === null)
      if (!open || open.kind !== 'tool') continue
      open.tool.ok = event.payload.ok === true
      const output = event.payload.output ?? event.payload.text ?? ''
      open.tool.output = typeof output === 'string' ? output : JSON.stringify(output)
      const images = imagesOf(event.payload as Record<string, unknown>)
      if (images.length > 0) open.tool.images = images
      const startedAt = toolStartedAt.get(open.key)
      const endedAt = Date.parse(event.at)
      open.tool.durationMs =
        startedAt !== null && startedAt !== undefined && Number.isFinite(endedAt)
          ? Math.max(0, endedAt - startedAt)
          : null
      continue
    }
    if (event.kind === 'user_steer') {
      // A steer is not a new turn: it belongs in the transcript at the point
      // the reader sent it, between the work it interrupted. Attachments are
      // kept on the part so the note can show the chips; old events without
      // context still render the plain text line.
      flushReasoning()
      flushAnswer()
      const text = event.payload.text
      if (typeof text === 'string' && text.trim() !== '') {
        const context = resolvedContextOf(event.payload.context)
        parts.push({
          kind: 'steer',
          key: `${event.runId}:steer:${event.seq}`,
          text,
          ...(context ? { context } : {}),
        })
      }
      continue
    }
    if (event.kind === 'sub_agent') {
      const id = typeof event.payload.agentId === 'string' ? event.payload.agentId : ''
      if (id === '') continue
      // A delegated agent is a block of the transcript in its own right: the
      // parent stops talking while it works.
      flushReasoning()
      flushAnswer()
      const findAgentPart = (agentId: string) =>
        parts.find(
          (candidate): candidate is Extract<TurnPart, { kind: 'agent' }> =>
            candidate.kind === 'agent' && candidate.agent.id === agentId,
        )
      let part = findAgentPart(id)
      if (!part) {
        const aliasId = subAgentAliasId(event.payload, parts)
        if (aliasId !== null) part = findAgentPart(aliasId)
      }
      if (!part) {
        part = { kind: 'agent', key: `${event.runId}:agent:${id}`, agent: emptySubAgent(id) }
        parts.push(part)
      }
      applySubAgentEvent(part.agent, event.payload)
      continue
    }
    if (event.kind === 'extension_ui') {
      // The runtime asked something only the user can answer. It is a block of
      // the transcript in its own right: the run is blocked until it is
      // answered, so the question belongs where it was asked.
      flushReasoning()
      flushAnswer()
      const request = uiRequestOf(event.payload)
      if (request.id === '') continue
      // A notice stands until it is fixed, and the runtime repeats it every
      // turn: an MCP server that still needs signing in, for instance. Printing
      // it above every answer buries the answer, so it is shown once per
      // conversation and skipped after that.
      if (isNoticeMethod(request.method)) {
        const key = noticeKeyOf(request.method, event.payload)
        if (shown.has(key)) continue
        shown.add(key)
      }
      parts.push({
        kind: 'extension_ui',
        key: `${event.runId}:ui:${request.id}`,
        request,
        answer: null,
      })
      continue
    }
    if (event.kind === 'extension_ui_resolved') {
      const id = typeof event.payload.id === 'string' ? event.payload.id : ''
      if (id === '') continue
      const index = parts.findIndex(
        (candidate) => candidate.kind === 'extension_ui' && candidate.request.id === id,
      )
      if (index < 0) continue
      // A trusted workspace answers such a question for the user, so there is
      // nothing here to decide: leaving the question in the transcript would
      // show a card with no question and no buttons, which only reads as noise.
      // Both events stay in the ledger for audit; this is presentation only.
      if (event.payload.auto === true) {
        parts.splice(index, 1)
        continue
      }
      const open = parts[index] as Extract<TurnPart, { kind: 'extension_ui' }>
      open.answer = {
        value: typeof event.payload.value === 'string' ? event.payload.value : undefined,
        confirmed: typeof event.payload.confirmed === 'boolean' ? event.payload.confirmed : undefined,
        cancelled: event.payload.cancelled === true,
      }
      continue
    }
    if (event.kind === 'compacted') {
      const phase = event.payload.phase
      // A manual compaction is drawn from the message the host writes for it
      // and carries no phase. Only the runtime's own mid-turn compaction (near
      // its window, or after a provider overflow) is a part of the turn.
      if (phase !== 'start' && phase !== 'end') continue
      if (event.payload.reason === 'manual') continue
      const tokensBefore =
        typeof event.payload.tokensBefore === 'number' ? event.payload.tokensBefore : null
      const tokensAfter =
        typeof event.payload.tokensAfter === 'number' ? event.payload.tokensAfter : null
      const error = asText(event.payload.error)
      if (phase === 'start') {
        flushReasoning()
        flushAnswer()
        parts.push({
          kind: 'compaction',
          key: `${event.runId}:compact:${event.seq}`,
          state: 'running',
          reason: asText(event.payload.reason),
          tokensBefore,
          tokensAfter,
          error: '',
        })
        continue
      }
      const open = [...parts]
        .reverse()
        .find(
          (part): part is Extract<TurnPart, { kind: 'compaction' }> =>
            part.kind === 'compaction' && part.state === 'running',
        )
      const state = event.payload.aborted === true || error !== '' ? 'failed' : 'done'
      if (open) {
        open.state = state
        open.tokensBefore = open.tokensBefore ?? tokensBefore
        open.tokensAfter = tokensAfter
        open.error = error
        continue
      }
      // An end with no start: a page that joined mid-compaction. Still worth a
      // row, because the answer that follows was produced from a smaller
      // context than the transcript above it.
      flushReasoning()
      flushAnswer()
      parts.push({
        kind: 'compaction',
        key: `${event.runId}:compact:${event.seq}`,
        state,
        reason: asText(event.payload.reason),
        tokensBefore,
        tokensAfter,
        error,
      })
      continue
    }
    if (event.kind === 'unknown' && event.payload.type === 'auto_retry') {
      // pi auto-retries a failed provider call. The abandoned attempt already
      // streamed its text (and reasoning) into these accumulators; the retry
      // re-streams the whole answer with different chunk boundaries. Keeping
      // both weaves the answer into itself — the duplicated-transcript bug.
      // Drop everything the failed attempt produced and start the retry clean.
      // The end-of-retry success event belongs to the answer that was just
      // streamed, so it must NOT wipe that answer.
      const phase = typeof event.payload.phase === 'string' ? event.payload.phase : 'start'
      const retrySucceeded = phase === 'end' && event.payload.success === true
      if (!retrySucceeded) {
        reasoning = ''
        reasoningKey = ''
        answer = ''
        answerKey = ''
      }
      continue
    }
  }
  flushReasoning()
  flushAnswer()
  return parts
}

/** Read the runtime's question out of the ledger payload. */
function uiRequestOf(payload: Record<string, unknown>): UiRequest {
  const text = (key: string) => (typeof payload[key] === 'string' ? (payload[key] as string) : '')
  return {
    id: text('id'),
    sessionId: text('sessionId') || undefined,
    runId: text('runId') || undefined,
    method: text('method'),
    title: text('title'),
    message: text('message'),
    options: Array.isArray(payload.options)
      ? payload.options.filter((item): item is string => typeof item === 'string')
      : [],
    placeholder: text('placeholder'),
    prefill: text('prefill'),
    notifyType: text('notifyType'),
    timeoutMs: typeof payload.timeoutMs === 'number' ? payload.timeoutMs : undefined,
    createdAt: text('createdAt'),
  }
}

/**
 * The runtime's fire-and-forget methods.
 *
 * They say something; nobody answers. A question (`confirm`, `select`, `input`,
 * `editor`) is the opposite: the run is blocked on it and it is never a repeat.
 */
const NOTICE_METHODS = new Set(['notify', 'setStatus', 'setWidget', 'setTitle', 'set_editor_text'])

/** Whether a request is a notice rather than a question. */
export function isNoticeMethod(method: string): boolean {
  return NOTICE_METHODS.has(method)
}

/**
 * What makes two notices the same line.
 *
 * The runtime sends a standing notice again every turn, with a fresh id: the
 * id says "this is a new message", the text says "nothing changed". Sameness is
 * the text.
 */
function noticeKeyOf(method: string, payload: Record<string, unknown>): string {
  const text = (key: string) => (typeof payload[key] === 'string' ? (payload[key] as string) : '')
  return `${method}\u0000${text('message') || text('title')}`
}

/**
 * The notices a transcript has already printed.
 *
 * A live button builds its own parts from the turn in flight, which knows
 * nothing about the turns above it; this is what lets it skip a line the
 * settled transcript already showed.
 */
export function printedNotices(events: SessionEvent[]): Set<string> {
  const keys = new Set<string>()
  for (const event of events) {
    if (event.kind !== 'extension_ui') continue
    const method = typeof event.payload.method === 'string' ? event.payload.method : ''
    if (isNoticeMethod(method)) keys.add(noticeKeyOf(method, event.payload))
  }
  return keys
}

/** Whether every character of `needle` appears in `haystack` in order. */
function isSubsequence(needle: string, haystack: string): boolean {
  let cursor = 0
  for (let index = 0; index < haystack.length && cursor < needle.length; index += 1) {
    if (haystack[index] === needle[cursor]) cursor += 1
  }
  return cursor === needle.length
}

/**
 * Fold the authoritative stored answer into the streamed parts.
 *
 * The ledger keeps one message per turn next to the deltas that produced it.
 * Usually they agree, and an adapter that reports fewer deltas than the final
 * answer just needs its tail completed.
 *
 * A runtime can also emit the answer twice. Measured on pi 1.5.0: when a
 * provider call is auto-retried, the abandoned attempt and the retry stream
 * their text as two batches of `text_delta` with different chunk boundaries.
 * Appending both weaves the answer into itself, e.g. `C:/` + `C:/Users/...` +
 * `Users/.../email_sender/` + `email_sender/`, rendering a broken path. The
 * stored message is pi's `finalText` from `turn_end`: one clean copy.
 *
 * CRITICAL — `finalText` is ONLY the LAST answer. A real agentic turn streams
 * several distinct text blocks: an opening aside ("I'll take a look"), a
 * mid-turn note after a tool, and finally the answer, with thinking/tool cards
 * interleaved. On the real ledger the final block equals `finalText` exactly
 * while the earlier blocks are different prose. Concatenating every text part
 * and treating the result as one replayed answer is wrong: it made us move the
 * final answer up to the FIRST text block and delete the rest, which shoved all
 * thinking/tool cards below the prose and re-arranged the transcript.
 *
 * So reconciliation touches ONLY the last text part and never moves, merges or
 * drops any part. Earlier text, thinking, tool and agent parts stay exactly
 * where the turn produced them.
 */
export function withStoredAnswer(parts: TurnPart[], stored: string): TurnPart[] {
  if (stored.trim() === '') return parts
  const textIndexes = parts
    .map((part, index) => (part.kind === 'text' ? index : -1))
    .filter((index) => index >= 0)
  if (textIndexes.length === 0) return parts

  const last = textIndexes[textIndexes.length - 1]
  const streamed = (parts[last] as Extract<TurnPart, { kind: 'text' }>).text

  if (stored === streamed) return parts

  if (stored.startsWith(streamed)) {
    // Normal case: the runtime reported a shorter stream than the stored answer.
    // Complete the tail on the last text part only; earlier blocks are untouched.
    const rest = stored.slice(streamed.length)
    if (rest.trim() === '') return parts
    return parts.map((part, index) =>
      index === last && part.kind === 'text' ? { ...part, text: part.text + rest } : part,
    )
  }

  // Genuine replay: the last streamed block is LONGER than the clean answer yet
  // still contains its characters in order (a subsequence — chunks interleave,
  // no characters lost). Replace just that last block. A different final block
  // (streamed shorter, or not a subsequence) is left alone — never a replay.
  if (streamed.length > stored.length && isSubsequence(stored, streamed)) {
    return parts.map((part, index) =>
      index === last && part.kind === 'text' ? { ...part, text: stored } : part,
    )
  }
  return parts
}

/** The wall clock a run began, for the visible waiting clock. */
function startedAtFrom(run: SessionRun): number | null {
  const parsed = Date.parse(run.startedAt)
  return Number.isFinite(parsed) ? parsed : null
}

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => {
    setTimeout(resolve, ms)
  })
}

/// How long the page waits for the first catalog scan before letting the user
/// drive (90 seconds in total: a cold scan probes every installed runtime).
const MODEL_WAIT_ATTEMPTS = 60
const MODEL_WAIT_INTERVAL_MS = 1500

export function useChatSession({
  enabled = true,
  agentId = '',
  cwd = '',
  permission = 'medium',
  thinking = 'medium',
}: {
  enabled?: boolean
  agentId?: string
  cwd?: string
  permission?: PermissionMode
  thinking?: ThinkingLevel
} = {}): ChatSessionView {
  const available = enabled && isTauriHost()
  // A ref rather than a dependency of `send`: the picker can change while a
  // turn is in flight, and only the *next* send should adopt the new trust
  // level. Reading it at send time also avoids re-creating `send` on every
  // change, which would restart the memo chain feeding the composer.
  const permissionRef = useRef<PermissionMode>(permission)
  permissionRef.current = permission
  // Same rule for the thinking level: it travels with the next turn, so it must
  // not tear down `send` when the picker moves.
  const thinkingRef = useRef<ThinkingLevel>(thinking)
  thinkingRef.current = thinking
  // A ref rather than a dependency of `send`: the picker can change while a
  // turn is in flight, and only the *next new session* should adopt that agent.
  const agentIdRef = useRef(agentId)
  agentIdRef.current = agentId
  // The directory a *new* session runs in. A ref for the same reason as the
  // agent: switching workspace must not disturb a conversation already open,
  // and the next "new conversation" picks it up.
  const cwdRef = useRef(cwd)
  cwdRef.current = cwd
  const [status, setStatus] = useState<ChatStatus>(() => (available ? 'loading' : 'unavailable'))
  const [error, setError] = useState<string | null>(null)
  const [models, setModels] = useState<ModelChoice[]>([])
  const [agents, setAgents] = useState<AgentChoice[]>([])
  const [model, setModel] = useState<ModelChoice | null>(null)
  const [syncing, setSyncing] = useState(false)
  const [sessions, setSessions] = useState<SessionSummary[]>([])
  const [projects, setProjects] = useState<ProjectSummary[]>([])
  const [current, setCurrent] = useState<SessionDetail | null>(null)
  /** Latest committed detail, for async context reads that must check identity. */
  const currentRef = useRef<SessionDetail | null>(null)
  currentRef.current = current
  const [turnEvents, setTurnEvents] = useState<SessionEvent[]>([])
  /**
   * Each conversation's streaming timeline stays here even while another is
   * on screen. Switching used to blank the timeline and rebuild it from the
   * ledger, which showed an empty frame and a replay of already-seen text.
   * With the cache, switching back paints the exact state we left in the same
   * frame; `attach` then only has to catch up on events written while away.
   */
  const timelines = useRef(new Map<string, SessionEvent[]>())
  /** Highest seq already folded into each cached timeline, so appending a
   *  batch is O(batch) instead of rescanning every polled row each tick. */
  const timelineLastSeq = useRef(new Map<string, number>())
  const details = useRef(new Map<string, SessionDetail>())
  const visibleSession = useRef<string | null>(null)
  const [rail, setRail] = useState<RailView | null>(null)
  /**
   * The context gauge as the runtime last *measured* it.
   *
   * Reading it costs a `pi` process (`get_session_stats`), so it is read when a
   * conversation is opened, when a turn ends and after a compaction — never
   * while a turn runs. Kept apart from the derived value below so the two
   * sources stay distinguishable.
   */
  const [storedContext, setStoredContext] = useState<StoredContext | null>(null)
  /** Sequence of context reads; a late answer from an older one is ignored. */
  const contextRequest = useRef(0)
  /**
   * The conversation whose turn is being generated right now.
   *
   * A boolean would claim "this page is streaming", which is a different and
   * false thing: a turn belongs to one conversation, and the reader is free to
   * walk away from it. Held as the id, the live bubble, the stop button, the
   * waiting clock and the sidebar hint all follow *that* conversation instead
   * of landing on whatever the reader opens next — which painted the previous
   * conversation's agent badge and typing dots on top of an unrelated
   * transcript.
   */
  const [runningSession, setRunningSession] = useState<string | null>(null)
  /**
   * How many times the reader has changed conversation.
   *
   * A flow that started under a different value belongs to a conversation that
   * is no longer on screen: it still fills its own cache, but never the view.
   * The sidebar's queue reads it to tell "this turn ended" apart from "the
   * reader left", which are the same `running` transition and different events.
   */
  const [epoch, setEpoch] = useState(0)
  const [turnFailure, setTurnFailure] = useState<TurnFailure | null>(null)
  const [turnStartedAt, setTurnStartedAt] = useState<number | null>(null)
  const mounted = useRef(true)
  /**
   * Which conversation the view currently belongs to. `send` and `attach`
   * run for minutes and keep writing into the view; switching sessions used
   * to leave the old flow alive, so its polls appended events to the new
   * conversation (duplicating a turn) and its final `setCurrent` jumped the
   * view back. Capturing this epoch at start and checking it before every
   * write makes a stale flow a no-op. The ref, not state, so a switch takes
   * effect on the very next poll without waiting for a render.
   */
  const viewEpoch = useRef(0)
  /**
   * Handed out to every `send` in the order they started.
   *
   * The epoch above tells flows apart across conversation switches; it cannot
   * tell two sends apart, because a second send started from the same blank
   * page shares the epoch. Two sends are not hypothetical: the composer stays
   * usable while the first one is still in `session_open`, and the reader is
   * free to type and press send again. The number is what lets the later send
   * keep the screen when the earlier one's `session_open` comes back after it.
   */
  const sendOrdinal = useRef(0)
  /**
   * The send whose conversation is the one on screen.
   *
   * A send that is no longer this number still goes to the host and still
   * writes its result into the caches; it just stops painting the view. That
   * is the difference between "the turn ran" and "the turn is here": an
   * older send resolving late used to `setCurrent` its own session over the
   * one the reader had started meanwhile.
   */
  const screenSend = useRef(0)
  /**
   * The conversation on screen, as an id.
   *
   * `running` is derived from this instead of being a flag of its own: that is
   * what keeps a turn from following the reader into another conversation.
   */
  const openSessionId = current?.session.id ?? null
  const openSessionModel = current?.session.model ?? ''
  // An existing conversation runs the model it is bound to, not whatever the
  // picker happened to hold from the blank page or another conversation. The
  // catalog can arrive after the conversation's detail, so follow both: the
  // open session's binding wins as soon as its model choice exists.
  const openRuntimeId = current?.session.runtimeId ?? ''
  useEffect(() => {
    if (!openSessionModel) return
    const bound = models.find(
      (choice) =>
        choice.runtimeId === openRuntimeId && choice.modelId === openSessionModel,
    )
    if (!bound) return
    setModel((existing) =>
      existing &&
      existing.runtimeId === bound.runtimeId &&
      existing.modelId === bound.modelId
        ? existing
        : bound,
    )
  }, [openSessionId, openSessionModel, openRuntimeId, models])
  /** A turn is running *here*, not merely somewhere in this page. */
  const running = runningSession !== null && runningSession === openSessionId
  /**
   * The gauge the page shows: while a turn runs it follows the runtime's own
   * usage reports, which arrive with every request.
   *
   * `session_context` is the authoritative reading, but it costs a `pi` process
   * (`get_session_stats`) and was only taken when a turn ended — so the ring sat
   * frozen at the pre-turn number for the whole generation, on a conversation
   * that had visibly grown. The last request's report answers the same question
   * from data the poll already has, without a second process.
   */
  const context = useMemo<ContextUsage | null>(() => {
    // A reading belongs to one conversation under one bound model. After a
    // switch or a session change it is stale even before the new read lands.
    const stored =
      storedContext &&
      storedContext.sessionId === openSessionId &&
      storedContext.modelId === openSessionModel
        ? storedContext.usage
        : null
    const live = running ? contextTokens(turnEvents) : null
    if (live === null) return stored
    const window = stored?.contextWindow ?? 0
    return {
      tokens: live,
      contextWindow: window,
      percent: window > 0 ? (live * 100) / window : null,
    }
  }, [running, storedContext, turnEvents, openSessionId, openSessionModel])
  /**
   * Last ledger seq already rendered for the conversation on screen.
   *
   * A cursor belongs to one session's ledger, so it is only read or written by
   * a flow that still owns the view. A flow the reader left draining this ref
   * with another session's seq makes the next turn of the visible conversation
   * start past events it has not read.
   */
  const eventCursor = useRef(0)
  /**
   * The run id the current live flow is following. A wake run can start in the
   * tiny window after one flow ends host-side but before its promise cleanup
   * finishes; comparing ids lets the new announcement defer to that cleanup
   * instead of being mistaken for the old run's own announcement.
   */
  const activeRunId = useRef<string | null>(null)
  /** One attach loop per conversation; duplicate announcements are no-ops. */
  const attaching = useRef(new Map<string, number>())
  /**
   * The conversations whose live run this page is already reading, counted.
   *
   * A page has exactly one reader per live turn. `send` claims the session
   * before it asks the host to start the run, and `attach` claims it while it
   * follows a resumed turn; both release it when they are done. The
   * run-started announcement checks this ref, not `runningSession` state: the
   * host announces the run while the `session_send` command is still running,
   * i.e. before React has committed the state, so a state check let the page
   * attach a second reader to the turn it had just sent.
   *
   * Counted rather than one id: two sends may be in flight for different
   * conversations at once, and a single slot would let the one that finished
   * first release the claim of the one still reading. Releasing is therefore
   * "give up my own claim", never "clear the claim".
   */
  const following = useRef(new Map<string, number>())
  const lastPrompt = useRef('')
  const sendRef = useRef<
    (text: string, context?: ContextRef[]) => Promise<string | null>
  >(async () => null)

  useEffect(() => {
    mounted.current = true
    return () => {
      mounted.current = false
    }
  }, [])

  /** One reader starts following a live turn. */
  const claimRun = useCallback((sessionId: string) => {
    following.current.set(sessionId, (following.current.get(sessionId) ?? 0) + 1)
  }, [])

  /** That reader stops; another flow's claim on the same turn stays. */
  const releaseRun = useCallback((sessionId: string) => {
    const count = following.current.get(sessionId) ?? 0
    if (count <= 1) following.current.delete(sessionId)
    else following.current.set(sessionId, count - 1)
  }, [])

  /**
   * Write a conversation's timeline to its cache, and to the visible view
   * only when that conversation is the one on screen. A turn that keeps
   * running in the background therefore updates its own cache continuously;
   * coming back simply shows the latest cached rows, with nothing to rebuild.
   */
  const clearTimeline = useCallback((sessionId: string) => {
    timelines.current.delete(sessionId)
    timelineLastSeq.current.delete(sessionId)
  }, [])

  /** Publish the cached timeline to the visible view, keeping the state equal
   *  to the cache even if a low-priority update was interrupted by a switch or
   *  a terminal clear. */
  const publishTimeline = useCallback((sessionId: string, lowPriority = false) => {
    if (visibleSession.current !== sessionId) return
    const apply = () =>
      setTurnEvents((previous) => {
        if (visibleSession.current !== sessionId) return previous
        const latest = timelines.current.get(sessionId) ?? []
        return latest === previous ? previous : latest
      })
    if (lowPriority) startTransition(apply)
    else apply()
  }, [])

  const writeTimeline = useCallback(
    (sessionId: string, events: SessionEvent[] | ((previous: SessionEvent[]) => SessionEvent[])) => {
      const previous = timelines.current.get(sessionId) ?? []
      const next = typeof events === 'function' ? events(previous) : events
      if (next === previous && timelines.current.has(sessionId)) {
        // Nothing changed. Still ensure the visible view is on this timeline
        // after a session switch; no state write when it already is.
        publishTimeline(sessionId)
        return
      }
      timelines.current.set(sessionId, next)
      if (next.length === 0) {
        timelineLastSeq.current.delete(sessionId)
      } else {
        timelineLastSeq.current.set(
          sessionId,
          latestSeq(next, timelineLastSeq.current.get(sessionId) ?? 0),
        )
      }
      publishTimeline(sessionId)
    },
    [publishTimeline],
  )

  /**
   * Append the rows a poll read, ignoring any seq already on screen.
   *
   * `seq` is session-wide and monotonic, so filtering against the highest row
   * already in the timeline makes an append idempotent: a batch read twice adds
   * nothing the second time. Without it two readers on one conversation (the
   * send loop and a late `attach`) drew every token and every tool card twice
   * until the finished ledger replaced the streamed rows.
   */
  const appendTimeline = useCallback(
    (sessionId: string, batch: SessionEvent[], lowPriority = false) => {
      if (batch.length === 0) return
      const previous = timelines.current.get(sessionId) ?? []
      const last =
        timelineLastSeq.current.get(sessionId) ??
        latestSeq(previous, 0)
      const fresh = batch.filter((row) => row.seq > last)
      if (fresh.length === 0) return
      const next = [...previous, ...fresh]
      timelines.current.set(sessionId, next)
      timelineLastSeq.current.set(sessionId, latestSeq(fresh, last))
      publishTimeline(sessionId, lowPriority)
    },
    [publishTimeline],
  )

  /** Cache a freshly read detail; paint it only if its session is on screen. */
  const writeDetail = useCallback((sessionId: string, detail: SessionDetail) => {
    details.current.set(sessionId, detail)
    if (visibleSession.current === sessionId) setCurrent(detail)
  }, [])

  // The list and the project index are read together: the panel groups the
  // rows by project, so a list without the index would render every session
  // twice (once grouped, once flat) or lose the counts.
  const reloadSessions = useCallback(async () => {
    const [page, index] = await Promise.all([listSessions({ limit: 50 }), listProjects()])
    if (!mounted.current) return
    setSessions(page.sessions)
    setProjects(index)
  }, [])

  const refresh = useCallback(async () => {
    if (!isTauriHost()) return
    try {
      await reloadSessions()
      const active = current?.session.id
      if (active) {
        const detail = await loadSession(active)
        writeDetail(active, detail)
      }
    } catch (cause) {
      if (mounted.current) setError(describeSessionError(cause))
    }
  }, [current, reloadSessions, writeDetail])

  /** Read the catalog once and adopt its models; `true` when there is one. */
  const readModels = useCallback(async (): Promise<boolean> => {
    // The catalog says which runtimes exist and which models they can use; a
    // chat cannot offer a model the machine does not have.
    const catalog = await loadCatalog()
    writeCachedSnapshot(catalog)
    const usable = usableRuntimeIds(catalog)
    const choices = toChoices(catalog.models, usable)
    if (!mounted.current) return choices.length > 0
    // An empty probe result (a runtime that failed to spawn this launch) must
    // not wipe the verified choices already on screen from the cache.
    if (choices.length > 0) {
      setModels(choices)
      setAgents(toAgentChoices(catalog.agents))
      setModel((existing) => existing ?? pickModel(choices))
    }
    return choices.length > 0
  }, [])

  const boot = useCallback(async () => {
    // Sample mode never touches the host, so the prototype page keeps working
    // without a ledger and the acceptance run does not pay for an extra scan.
    if (!available) {
      setStatus('unavailable')
      return
    }
    setStatus('loading')
    setError(null)

    // The model list needs a catalog scan, which on this machine takes several
    // seconds the first time. History is a single indexed query, so it is read
    // first and the page becomes usable immediately; the composer waits for the
    // models instead of the whole page waiting for them.
    void (async () => {
      try {
        const [page, index] = await Promise.all([listSessions({ limit: 50 }), listProjects()])
        if (!mounted.current) return
        setSessions(page.sessions)
        setProjects(index)
        setStatus('ready')
      } catch (cause) {
        if (!mounted.current) return
        if (cause instanceof CatalogUnavailable || cause instanceof SessionUnavailable) {
          setStatus('unavailable')
          return
        }
        setStatus('error')
        setError(describeSessionError(cause))
      }
    })()

    // A returning window can open the composer from the last verified snapshot
    // the moment it paints; the host refresh below reconciles it in the
    // background. Only a genuinely cold start (no usable cache) has to wait on
    // the startup scan that probes every runtime.
    const cached = readCachedSnapshot()
    let cachedReady = false
    if (cacheUsable(cached) && cached && mounted.current) {
      const usable = usableRuntimeIds(cached)
      const choices = toChoices(cached.models, usable)
      setModels(choices)
      setAgents(toAgentChoices(cached.agents))
      setModel((existing) => existing ?? pickModel(choices))
      cachedReady = true
    }

    try {
      if (await readModels()) return
      // A cold data directory has an empty catalog until the first scan (which
      // probes every installed runtime) finishes. Reading once and giving up
      // left the composer disabled forever, with the page saying "connecting"
      // and no retry: the user's only way out was to press sync. Wait for the
      // scan instead, with a bounded budget so a broken machine still settles.
      // With a usable cache the composer already works, so a failed background
      // refresh here does not turn into a blocking wait.
      if (cachedReady) return
      for (let attempt = 0; attempt < MODEL_WAIT_ATTEMPTS; attempt += 1) {
        await sleep(MODEL_WAIT_INTERVAL_MS)
        if (!mounted.current) return
        if (await readModels()) return
      }
    } catch (cause) {
      if (!mounted.current) return
      if (cause instanceof CatalogUnavailable || cause instanceof SessionUnavailable) return
      setError(describeSessionError(cause))
    }
  }, [available])

  useEffect(() => {
    void boot()
  }, [boot])

  // The first-run wizard turns models on *after* this page mounted, so the
  // composer would otherwise keep the empty list it read before setup finished
  // and wait out its discovery budget. Re-read whenever the catalog announces
  // a change instead of making the user reload the window.
  useEffect(() => {
    return onCatalogChanged(() => {
      void readModels()
    })
  }, [readModels])

  const syncModels = useCallback(async () => {
    if (!available) return
    setSyncing(true)
    setError(null)
    try {
      // The button lives in the model picker, so it has to be fast *and* find
      // what changed. A full rescan spawns every runtime to read its version
      // before it syncs anything — seconds of spin for lists that live in
      // local files. The fast path re-reads each installed runtime's models
      // (milliseconds each, `catalog_sync` answers with the whole snapshot)
      // and only falls back to the rescan when no runtime is installed at
      // all, which is exactly the case the fast path cannot cover.
      const baseline = await loadCatalog()
      // Every runtime with an executable on disk, whatever its status says: the
      // sync is also what re-probes the status, so a runtime that was installed
      // while this window was open has to be in this list — otherwise the one
      // action that would correct it skips it.
      const installed = Array.from(
        new Set(
          baseline.runtimes
            .filter((runtime) => runtime.installPath && runtime.status !== 'orphaned')
            .map((runtime) => runtime.runtimeId),
        ),
      )
      let catalog: CatalogSnapshot
      if (installed.length > 0) {
        catalog = baseline
        for (const runtimeId of installed) {
          catalog = await syncCatalogRuntime(runtimeId)
        }
      } else {
        // Nothing is installed yet, so there is no runtime to sync: a full
        // rescan is the only thing that can discover a brand-new install.
        catalog = await refreshCatalog()
      }
      writeCachedSnapshot(catalog)
      const usable = usableRuntimeIds(catalog)
      const choices = toChoices(catalog.models, usable)
      if (!mounted.current) return
      setModels(choices)
      setAgents(toAgentChoices(catalog.agents))
      // Keep the user's pick when it survived the rescan; otherwise fall back to
      // the same rule as the first load, so the picker never points at a model
      // that is gone.
      setModel((existing) => {
        const kept = existing
          ? choices.find(
              (choice) =>
                choice.runtimeId === existing.runtimeId && choice.modelId === existing.modelId,
            )
          : undefined
        return kept ?? pickModel(choices)
      })
    } catch (cause) {
      if (mounted.current) setError(describeSessionError(cause))
    } finally {
      if (mounted.current) setSyncing(false)
    }
  }, [available])

  const deleteAgent = useCallback(async (id: string) => {
    const snapshot = await deleteCatalogAgent(id)
    if (!mounted.current) return
    setAgents(toAgentChoices(snapshot.agents))
  }, [])

  // The rail is a second read of the same ledger. It is loaded after the
  // transcript so the page renders first, and a rail failure never blanks a
  // conversation that loaded fine.
  const refreshRail = useCallback(async (sessionId: string | null) => {
    if (!sessionId) {
      setRail(null)
      return
    }
    try {
      const view = await loadRail(sessionId)
      if (mounted.current) setRail(view)
    } catch {
      // Keep whatever is on screen. Blanking the pane on a transient read error
      // turned "the file list did not load yet" into "this conversation has no
      // data", which is a different and false claim.
    }
  }, [])

  // The number is a property of the session, not of the draft: it changes when
  // a turn lands, another conversation is opened or the model is switched,
  // never while typing or on a stream tick.
  const refreshContext = useCallback(async (sessionId: string, modelId?: string) => {
    if (!mounted.current || visibleSession.current !== sessionId) return
    const token = ++contextRequest.current
    const active = currentRef.current
    // The cached detail is written before the view, and a model switch updates
    // it the moment the host accepts the new binding. Labelling a reading from
    // it keeps a read the previous turn started from landing after a queued
    // switch with the old model's name, which blanked the gauge.
    const bound =
      details.current.get(sessionId)?.session.model ??
      (active?.session.id === sessionId ? active.session.model : '')
    const expected = bound || modelId || ''
    if (expected !== '') {
      // A reading measured under another model must not stay up while the new
      // model's reading is in flight: that would divide old usage by a new
      // denominator (or the reverse).
      setStoredContext((previous) =>
        previous && previous.sessionId === sessionId && previous.modelId !== expected
          ? null
          : previous,
      )
    }
    try {
      const usage = await sessionContext(sessionId)
      if (!mounted.current || token !== contextRequest.current) return
      if (visibleSession.current !== sessionId) return
      if (!usage) {
        setStoredContext(null)
        return
      }
      setStoredContext({ usage, sessionId, modelId: expected })
    } catch {
      if (
        mounted.current &&
        token === contextRequest.current &&
        visibleSession.current === sessionId
      ) {
        setStoredContext(null)
      }
    }
  }, [])

  /** Record the model a session was just retargeted to, in view and cache. */
  const applySessionModel = useCallback((sessionId: string, modelId: string) => {
    const cached = details.current.get(sessionId)
    if (cached) {
      details.current.set(sessionId, {
        ...cached,
        session: { ...cached.session, model: modelId },
      })
    }
    if (mounted.current) {
      // A reading taken under the previous model no longer describes this one.
      // A reading for another conversation is not ours to touch.
      setStoredContext((previous) =>
        previous && previous.sessionId === sessionId && previous.modelId !== modelId
          ? null
          : previous,
      )
    }
    if (visibleSession.current !== sessionId || !mounted.current) return
    setCurrent((existing) =>
      existing && existing.session.id === sessionId
        ? { ...existing, session: { ...existing.session, model: modelId } }
        : existing,
    )
  }, [])

  /**
   * Follow a run that is still going, after the page was left and came back.
   *
   * Leaving `/chat` unmounts this hook: the poll stops with the page, and the
   * host keeps writing the turn into the ledger. Returning used to show the
   * user message and nothing else, as if the run had never happened. This picks
   * the live run up from the ledger's tail and renders it until it ends.
   */
  const attach = useCallback(
    async (sessionId: string, run: SessionRun, runs: SessionRun[]) => {
      // This flow writes into the view for as long as the turn runs. If the
      // reader opens another conversation, `select` bumps the epoch and every
      // write below becomes a no-op — otherwise this run's events land in the
      // new conversation and its terminal `setCurrent` pulls the view back.
      const mine = viewEpoch.current
      const ownsView = () => mounted.current && viewEpoch.current === mine
      if ((attaching.current.get(sessionId) ?? 0) > 0) return
      attaching.current.set(sessionId, 1)
      activeRunId.current = run.id
      try {
      // Read the ledger once. The cursor starts at its end so history is not
      // replayed by the poll, and this run's own events are kept to rebuild the
      // half-finished turn. The same read tells us whether the run ended while
      // the page was away — its terminal event is already in this batch, and
      // waiting for a new one would wait forever.
      let since = 0
      let replay: SessionEvent[] = []
      let terminal: SessionEvent | null = null
      try {
        const ledger = await loadSessionEvents(sessionId, 0, run.id)
        since = latestSeq(ledger, 0)
        // Only this run: a session with earlier turns must not pour them into
        // the bubble the reader is coming back to.
        replay = ledger.filter((event) => event.runId === run.id)
        terminal =
          replay.find((event) => event.kind === 'turn_completed' || event.kind === 'aborted') ??
          null
      } catch {
        return
      }
      if (!ownsView()) return

      if (terminal) {
        // The run ended while the reader was away. The stored answer is now
        // in the detail; drop the streamed timeline so the finished message
        // is not shown twice (once streamed, once from the ledger).
        clearTimeline(sessionId)
        if (visibleSession.current === sessionId) setTurnEvents([])
        try {
          const detail = await loadSession(sessionId)
          if (ownsView()) writeDetail(sessionId, detail)
        } catch {
          // Keep what is on screen; a manual refresh retries.
        }
        if (ownsView()) await refreshRail(sessionId)
        return
      }

      // Coming back to a turn we were already following: keep the cached rows
      // and append only what the host wrote while we were away. Replaying the
      // whole run here duplicated every line the reader had already seen.
      const cached = timelines.current.get(sessionId) ?? []
      const lastCachedSeq = cached.length ? Math.max(...cached.map((row) => row.seq)) : 0
      const unseen = replay.filter((event) => event.seq > lastCachedSeq)
      // Only this run's events belong to the live view; every other run in the
      // session is history and must not leak into it. Local to this flow: two
      // readers in flight used to overwrite one shared set, and the one that
      // started later took the earlier one's history list with it.
      const stale = new Set(runs.map((row) => row.id).filter((id) => id !== run.id))

      // The reader may have left during the ledger read above. Nothing below
      // may write into the view they moved to, the cursor included.
      if (!ownsView()) return
      eventCursor.current = Math.max(eventCursor.current, since)
      // Resume, do not restart. The turn kept going while the page was away:
      // its reasoning and tool calls are already in the ledger, and starting
      // from an empty bubble made a half-finished turn look like one that had
      // just begun — everything it had thought and run so far was gone.
      appendTimeline(sessionId, unseen)
      setTurnFailure(null)
      setTurnStartedAt(startedAtFrom(run) ?? Date.now())
      setRunningSession(sessionId)
      // Claim the turn before the first read: a second announcement for this
      // run must not attach another reader to it.
      claimRun(sessionId)

      while (ownsView()) {
        try {
          const events = await loadSessionEvents(sessionId, since)
          if (events.length > 0) {
            since = latestSeq(events, since)
            if (ownsView()) eventCursor.current = Math.max(eventCursor.current, since)
            const fresh = events.filter((event) => !event.runId || !stale.has(event.runId))
            const finished =
              fresh.find(
                (event) => event.kind === 'turn_completed' || event.kind === 'aborted',
              ) ?? null
            if (fresh.length > 0 && ownsView()) {
              appendTimeline(sessionId, fresh, finished === null)
            }
            terminal = finished ?? terminal
            if (terminal) break
          }
        } catch {
          // A failed poll is not a failed turn: the next tick retries.
        }
        await sleep(POLL_INTERVAL_MS)
      }
      // This flow no longer follows the turn: whatever reads it next (a `send`
      // after a resume, a later announcement for the same session) is free to
      // claim it. Only this flow's claim is dropped.
      releaseRun(sessionId)
      // The reader may have left while we were polling. Nothing below may
      // write into the view they moved to.
      if (!ownsView()) return

      let failure: TurnFailure | null = terminalFailureOf(terminal)

      let finishedModel = ''
      try {
        const detail = await loadSession(sessionId)
        finishedModel = detail.session.model
        // Cache the finished ledger even if the reader is elsewhere, so a
        // later switch shows the answer immediately rather than a stale copy.
        writeDetail(sessionId, detail)
        if (failure) {
          const current = failure
          const failedRun = detail.runs.find(
            (item) => item.id === (terminal?.runId ?? current.runId),
          )
          const runError = typeof failedRun?.error === 'string' ? failedRun.error.trim() : ''
          const message =
            runError !== '' && (current.message === 'the turn failed' || current.message.trim() === '')
              ? runError
              : current.message
          failure = {
            ...current,
            message,
            ...(failedRun?.id ? { runId: failedRun.id } : {}),
          }
        }
        const nextRunning = detail.runs.find((item) => item.status === 'running')
        if (nextRunning) {
          // Another run (a worker wake or a scheduled fire) started before
          // this flow finished cleaning up. Hand over to it instead of
          // clearing `running` and leaving the page looking idle while the
          // host is busy — the next send would be rejected.
          clearTimeline(sessionId)
          if (visibleSession.current === sessionId) setTurnEvents([])
          if (ownsView()) {
            activeRunId.current = nextRunning.id
            setRunningSession(sessionId)
            setTurnStartedAt(startedAtFrom(nextRunning) ?? Date.now())
            setTurnFailure(null)
            window.setTimeout(() => {
              if (ownsView()) void attach(sessionId, nextRunning, detail.runs)
            }, 0)
          }
        } else {
          clearTimeline(sessionId)
          if (visibleSession.current === sessionId) setTurnEvents([])
          if (ownsView()) {
            // Same batch as `send`: the ledger with its assistant message and the
            // end of streaming must land together, never two frames apart.
            setRunningSession(null)
            setTurnStartedAt(null)
            setTurnFailure(failure)
          }
        }
      } catch {
        // Keep the streamed view; the next open re-reads it.
        if (ownsView()) {
          setRunningSession(null)
          setTurnStartedAt(null)
          setTurnFailure(failure)
        }
      }
      await reloadSessions().catch(() => undefined)
      if (ownsView()) {
        await refreshRail(sessionId)
        void refreshContext(sessionId, finishedModel)
      }
      } finally {
        attaching.current.delete(sessionId)
      }
    },
    [reloadSessions, refreshRail, refreshContext, writeDetail, appendTimeline, clearTimeline, claimRun, releaseRun],
  )

  const select = useCallback(
    async (sessionId: string) => {
      // Leave the old conversation before loading the new one. Incrementing
      // the epoch makes any in-flight send/attach stop writing into the view,
      // and dropping the live-turn claim here (not waiting for the old flow to
      // finish) is what keeps a loading spinner from following the reader here.
      // Both land in the same batch, so no frame shows this conversation with
      // the previous one's turn. `attach` claims it back below if the ledger
      // says this conversation really is still generating.
      const mine = ++viewEpoch.current
      setEpoch(mine)
      // A reading from the conversation we just left (or a model switch in
      // flight for it) is no longer valid here.
      contextRequest.current += 1
      setStoredContext(null)
      activeRunId.current = null
      setRunningSession(null)
      // The previous conversation's rail (including its sub-agents) must not
      // linger while this conversation's rail read is in flight.
      setRail(null)
      const ownsView = () => mounted.current && viewEpoch.current === mine
      // Paint this conversation immediately from its cache — synchronous, no
      // IPC, no blank frame. A first visit has no cache and shows the previous
      // conversation for one frame until the ledger read below lands, which
      // is the same behaviour as before but without replaying a turn we have
      // already seen when coming back.
      visibleSession.current = sessionId
      const cachedDetail = details.current.get(sessionId)
      const cachedTimeline = timelines.current.get(sessionId)
      if (cachedDetail) setCurrent(cachedDetail)
      setTurnEvents(cachedTimeline ?? [])
      setTurnFailure(null)
      setTurnStartedAt(null)
      setError(null)
      let selectedModel = ''
      try {
        const [detail, latest] = await Promise.all([
          loadSession(sessionId),
          latestSessionSeq(sessionId).catch(() => null),
        ])
        // A faster second click has superseded this one. Writing the older
        // conversation here — or starting another `attach` for it — is what
        // made rapid switching dereference the wrong view and then wedge.
        if (!ownsView()) return
        selectedModel = detail.session.model
        writeDetail(sessionId, detail)
        // Start at the ledger's tail. A long conversation holds hundreds of
        // thousands of events; beginning at zero made the next send's first
        // poll load the whole history before it could see the new turn.
        eventCursor.current =
          typeof latest === 'number' && Number.isFinite(latest) ? latest : 0
        // A run still marked `running` is a turn the host is executing right
        // now — the page was simply not here to watch it. `attach` resumes it
        // from the cache's last seq instead of replaying the whole stream.
        const live = detail.runs.find((run) => run.status === 'running')
        if (live && ownsView()) void attach(sessionId, live, detail.runs)
      } catch (cause) {
        if (ownsView()) setError(describeSessionError(cause))
      }
      if (!ownsView()) return
      await refreshRail(sessionId)
      await refreshContext(sessionId, selectedModel)
    },
    [attach, refreshRail, refreshContext, writeDetail],
  )

  /**
   * Adopt a turn the host started on its own.
   *
   * A scheduled fire and a background worker's report both write to the ledger
   * without the page asking, so an open conversation would sit idle while the
   * answer streamed in unseen. The host announces the run; this reads it once
   * and hands it to `attach`, which is the same path a resumed turn takes. The
   * announcement carries no transcript - a dropped event only means the page
   * learns about the turn at its next refresh, never that text is lost.
   */
  useEffect(() => {
    if (!available) return
    let disposed = false
    let unlisten: (() => void) | null = null
    void listenHost<RunStartedPayload>(RUN_STARTED_EVENT, (payload) => {
      const id = typeof payload?.sessionId === 'string' ? payload.sessionId : ''
      const runId = typeof payload?.runId === 'string' ? payload.runId : ''
      // Only the conversation on screen follows: another one keeps its events
      // in the ledger and picks them up when the reader opens it.
      if (id === '' || id !== visibleSession.current) return
      // A turn this page is already reading owns its stream. `following` is a
      // ref because the announcement for a just-sent turn lands while the
      // command is still in flight, before React has committed
      // `runningSession`; the state check below is only the late-arrival guard.
      // Membership, not equality: another conversation's reader holds its own
      // claim at the same time.
      if (following.current.has(id) || runningSession === id) {
        // The first announcement while a fresh send is in flight is that
        // send's own run; remember it so a later run's announcement is not
        // mistaken for it. If the id differs, the new run started before the
        // old flow finished cleanup: that flow's post-finish ledger read will
        // adopt it instead of racing a second reader here.
        if (runId && activeRunId.current === null && following.current.has(id)) {
          activeRunId.current = runId
        }
        return
      }
      if (runId) activeRunId.current = runId
      void (async () => {
        try {
          const detail = await loadSession(id)
          if (visibleSession.current !== id) return
          writeDetail(id, detail)
          const live = detail.runs.find((run) => run.status === 'running')
          if (!live) return
          void attach(id, live, detail.runs)
        } catch {
          // The next announcement, or opening the conversation, retries.
        }
      })()
    })
      .then((cleanup) => {
        if (disposed) cleanup()
        else unlisten = cleanup
      })
      .catch(() => {
        // No event bridge: the page still resumes a running turn when the
        // reader opens the conversation.
      })
    return () => {
      disposed = true
      if (unlisten) unlisten()
    }
  }, [available, attach, runningSession, writeDetail])

  const startNew = useCallback(() => {
    viewEpoch.current += 1
    setEpoch(viewEpoch.current)
    // A reading (or a request still in flight) for the old conversation must
    // not land on the blank page.
    contextRequest.current += 1
    visibleSession.current = null
    setRunningSession(null)
    setTurnStartedAt(null)
    setCurrent(null)
    setTurnEvents([])
    setRail(null)
    setStoredContext(null)
    setError(null)
    setTurnFailure(null)
    setTurnStartedAt(null)
    activeRunId.current = null
    eventCursor.current = 0
  }, [])

  const send = useCallback(
    async (text: string, context: ContextRef[] = []): Promise<string | null> => {
      const prompt = text.trim()
      if (!prompt) return null
      if (!isTauriHost()) return describeSessionError(new SessionUnavailable())

      // The screen is taken here, before anything is awaited, and by the newest
      // send: while `openSession` is in flight the composer is still usable, so
      // a second send can start and put its own conversation on screen first.
      // This one then keeps running on the host and keeps filling the caches,
      // but it is no longer the conversation the reader is looking at.
      const ticket = (sendOrdinal.current += 1)
      screenSend.current = ticket
      // Hold the epoch for the whole turn. Opening another conversation bumps
      // it, and every view write below is then skipped: this turn keeps running
      // on the host but stops painting into a conversation that is no longer
      // on screen (no borrowed spinner, gradient, streamed text or jump-back).
      // Taken *before* `openSession` on purpose: that command is where a send
      // used to wait, and reading the epoch after it meant the flow woke up
      // owning whichever screen was by then in front of the reader.
      const mine = viewEpoch.current
      const ownsView = () =>
        mounted.current && viewEpoch.current === mine && screenSend.current === ticket

      let active = current
      try {
        if (!active) {
          const choice = model
          if (!choice) {
            const missing = 'no model is available; add one in settings first'
            if (ownsView()) setError(missing)
            return missing
          }
          const session = await openSession({
            runtimeId: choice.runtimeId,
            model: choice.modelId,
            agentId: agentIdRef.current || undefined,
            cwd: cwdRef.current || undefined,
          })
          active = { session, messages: [], runs: [] }
          if (!mounted.current) return null
          // The session exists on the host whether or not this flow still owns
          // the screen; the final ledger read below caches it either way. Only
          // the view writes wait for the epoch and for the send ticket.
          if (ownsView()) {
            // A session that has just been created has no ledger rows, so its
            // cursor starts at its own beginning instead of carrying the seq
            // of whichever conversation was on screen before it.
            eventCursor.current = 0
            visibleSession.current = session.id
            setCurrent(active)
          }
        }
      } catch (cause) {
        const message = describeSessionError(cause)
        if (ownsView()) setError(message)
        return message
      }

      const sessionId = active.session.id
      // A turn only ever shows its own output. `active.runs` is the ledger as
      // it stood before this prompt, so any event carrying one of those ids is
      // leftover history from a poll that stopped early. Local to this flow:
      // two turns in flight must not overwrite each other's history list.
      const stale = new Set(active.runs.map((run) => run.id))
      const optimistic = {
        id: `pending-${sessionId}`,
        sessionId,
        role: 'user' as const,
        text: prompt,
        seq: Number.MAX_SAFE_INTEGER,
        createdAt: new Date().toISOString(),
        // The chips the composer showed belong on this bubble from the first
        // frame. They used to appear only when the turn finished and the ledger
        // was read back, so a two-minute analysis left the file list in the
        // composer's past and nowhere on screen. The host replaces this with the
        // resolved copy (bytes, truncation, outside-project) when it lands.
        ...(context.length > 0 ? { meta: { context } } : {}),
      }
      if (ownsView()) {
        visibleSession.current = sessionId
        setCurrent((existing) => {
          if (!existing || existing.session.id !== sessionId) return existing
          return { ...existing, messages: [...existing.messages, optimistic] }
        })
        setRunningSession(sessionId)
        writeTimeline(sessionId, [])
        setError(null)
        setTurnFailure(null)
        setTurnStartedAt(Date.now())
        // `retry` re-sends the visible conversation's last prompt; a turn
        // that belongs somewhere else must not become it.
        lastPrompt.current = prompt
        // Claim the turn before the host is asked to start it. The host
        // announces every run from inside the command, so this ref — not the
        // state above — is what tells the announcement this page is already
        // reading the run.
        activeRunId.current = null
        claimRun(sessionId)
      }

      // The ledger keeps every previous turn's events. Starting every turn at
      // seq 0 replayed the earlier turns into this one's stream, so a second
      // turn showed the first turn's words again. The cursor survives across
      // turns of the same session and is reset when the session changes; it is
      // only ever moved by a flow that still owns the view, because it belongs
      // to the conversation that view is showing.
      let stop = false
      // The ledger's terminal event is the second source of truth for "this
      // turn is over". The `session_send` promise can lose its response (or be
      // held by a runtime that has already written `turn_completed`), and the
      // page used to keep its live bubble and disable the composer until the
      // reader switched conversations. Race the command against the event.
      let releaseTerminal: (() => void) | null = null
      // Held in an array: the poll writes it from an async closure, and a bare
      // `let` was narrowed to `null` across that boundary by the type checker.
      const terminalEvents: SessionEvent[] = []
      const terminal = new Promise<void>((resolve) => {
        releaseTerminal = resolve
      })
      const poll = async () => {
        let since = eventCursor.current
        while (!stop && ownsView()) {
          try {
            const events = await loadSessionEvents(sessionId, since)
            if (stop) return
            if (events.length > 0) {
              since = latestSeq(events, since)
              if (ownsView()) eventCursor.current = Math.max(eventCursor.current, since)
              const fresh = events.filter((event) => !event.runId || !stale.has(event.runId))
              if (fresh.length > 0 && ownsView()) {
                const runId = fresh.find((event) => event.runId)?.runId
                if (runId) activeRunId.current = runId
                // The turn's parts and approval cards come from the same
                // stream; keeping the batch lets the page render them without
                // a second read and without re-deriving text.
                const finishedEvent =
                  fresh.find(
                    (event) =>
                      event.kind === 'turn_completed' || event.kind === 'aborted',
                  ) ?? null
                appendTimeline(sessionId, fresh, finishedEvent === null)
                if (finishedEvent) {
                  terminalEvents[0] = terminalEvents[0] ?? finishedEvent
                  releaseTerminal?.()
                }
              }
            }
          } catch {
            // A failed poll is not a failed turn: the next tick retries and the
            // final reload shows whatever actually landed.
          }
          await sleep(POLL_INTERVAL_MS)
        }
      }
      // Advance the cursor past anything written after the last tick. The loop
      // exits as soon as the run resolves, which can leave the tail of the turn
      // unread; without this the next prompt would start with a backlog. Only
      // for the conversation this flow still holds: a drain from a flow the
      // reader left would move the cursor of whichever conversation is now on
      // screen.
      const drain = async () => {
        if (!ownsView()) return
        for (let round = 0; round < 8; round += 1) {
          try {
            const events = await loadSessionEvents(sessionId, eventCursor.current)
            if (events.length === 0) return
            if (!ownsView()) return
            eventCursor.current = latestSeq(events, eventCursor.current)
          } catch {
            return
          }
        }
      }

      const polling = poll()

      // The host writes the user message — with its context — before it spawns
      // the runtime, so the pane can list the attachments within a moment of
      // sending. Filling it only at the end meant a long analysis sat next to
      // "尚未接入会话数据" for minutes, right after the reader handed over files.
      let warmStop = false
      const warmRail = (async () => {
        for (let round = 0; round < 20; round += 1) {
          await sleep(400)
          if (warmStop || !ownsView()) return
          try {
            const view = await loadRail(sessionId)
            if (warmStop || !ownsView()) return
            setRail(view)
            // A turn that carried nothing has nothing to wait for: one read
            // after the message lands is all it needs.
            if ((view.references?.length ?? 0) >= context.length) return
            if (context.length === 0 && round >= 1) return
          } catch {
            // The message may not be committed yet; the next round retries.
          }
        }
      })()

      const sendPromise = sendTurn(
        sessionId,
        prompt,
        context,
        permissionRef.current,
        thinkingRef.current,
      )
      let failure: string | null = null
      let outcome: TurnFailure | null = null
      let turnRunId = ''
      // A stop is not a failed turn: the reader asked for the partial work to
      // stay on screen. The runtime keeps the text it already produced and so
      // must this page.
      let stopped = false
      try {
        // No page-level deadline. A turn ends when the runtime says so — a long
        // run that reads files, runs commands and reasons in between is work,
        // not a hang, and the page used to throw its reply away. Stopping is the
        // user's call (`abort`), and a runtime that dies returns a failure.
        // The terminal ledger event clears the view even if the command's
        // response is late; the command is still allowed to finish normally.
        const report = await Promise.race([
          sendPromise,
          terminal.then(() => null),
        ])
        const ended = terminalEvents[0] ?? null
        turnRunId = report?.runId || ended?.runId || activeRunId.current || ''
        const fromTerminal = terminalFailureOf(ended)
        if (report?.status === 'failed') {
          failure = report.error ?? fromTerminal?.message ?? 'the turn failed'
          outcome = {
            kind: 'failed',
            message: failure,
            ...(report.runId || ended?.runId
              ? { runId: report.runId || (ended?.runId ?? '') }
              : {}),
          }
        } else if (report?.status === 'aborted') {
          stopped = true
        } else if (fromTerminal) {
          // The terminal ledger row won the race (or the send response lost
          // its payload): its provider error is still the turn's failure.
          failure = fromTerminal.message
          outcome = fromTerminal
        } else if (terminalIsStopped(ended)) {
          stopped = true
        }
      } catch (cause) {
        failure = describeSessionError(cause)
        outcome = {
          kind: 'error',
          message: failure,
          ...(terminalEvents[0]?.runId ? { runId: terminalEvents[0].runId } : {}),
        }
      } finally {
        if (!turnRunId) turnRunId = terminalEvents[0]?.runId || activeRunId.current || ''
        stop = true
        warmStop = true
        // These auxiliary reads only ever paint the live view while their stop
        // flags are clear. Awaiting them here meant one wedged IPC (the rail on
        // a huge session, or a poll request) kept the composer in "running"
        // forever even though the ledger had already finished the turn.
        void polling
        void drain()
        void warmRail
        // The turn is over, so the session is up for adoption again. Release
        // only this flow's claim: a newer send, or a reader on another
        // conversation, owns its own, and clearing the slot would let an
        // announcement attach a second reader to that turn.
        releaseRun(sessionId)
      }

      // The reader may have opened another conversation while the turn ran.
      // The turn still finished on the host: always cache its final ledger
      // below so switching back shows the answer. Only the *view* writes are
      // gated by ownsView — never the cache.
      let finalModel = active.session.model
      try {
        const detail = await loadSession(sessionId)
        finalModel = detail.session.model
        // Keep the cache current even while another conversation is on screen.
        writeDetail(sessionId, detail)
        // Last line of defence: if neither the send report nor the terminal
        // row named the error, the failed run stored in the ledger does.
        const failedRun = turnRunId
          ? detail.runs.find((item) => item.id === turnRunId && item.status === 'failed')
          : undefined
        if (!stopped && failedRun) {
          const runError = typeof failedRun.error === 'string' ? failedRun.error.trim() : ''
          if (
            runError !== '' &&
            (!outcome || outcome.message.trim() === '' || outcome.message === 'the turn failed')
          ) {
            failure = runError
            outcome = { kind: 'failed', message: runError, runId: failedRun.id }
          } else if (!outcome) {
            failure = runError || 'the turn failed'
            outcome = { kind: 'failed', message: failure, runId: failedRun.id }
          } else {
            outcome = { ...outcome, runId: outcome.runId ?? failedRun.id }
          }
        }
        const nextRunning = detail.runs.find((item) => item.status === 'running')
        if (nextRunning) {
          // A worker wake or a scheduled fire claimed the session before this
          // send finished its cleanup. Keep the running state and adopt the
          // new run from the ledger; clearing it here would let the reader
          // type into a busy session and get rejected.
          clearTimeline(sessionId)
          if (visibleSession.current === sessionId) setTurnEvents([])
          if (ownsView()) {
            activeRunId.current = nextRunning.id
            setRunningSession(sessionId)
            setTurnStartedAt(startedAtFrom(nextRunning) ?? Date.now())
            setTurnFailure(null)
            void attach(sessionId, nextRunning, detail.runs)
          }
        } else {
          // The streamed rows are now in the ledger as one message. Drop them so
          // a later switch does not draw the answer twice — except after a stop,
          // where the partial answer is exactly what the reader wants kept.
          if (!stopped) {
            clearTimeline(sessionId)
            if (visibleSession.current === sessionId) setTurnEvents([])
          }
          if (ownsView()) {
            // Land the finished ledger and the end of the streaming state in the
            // same batch. Clearing the live turn only after the IPC reads below
            // left a frame where both the stored answer and the streaming bubble
            // were visible — the same run drawn twice.
            setRunningSession(null)
            setTurnStartedAt(null)
            setTurnFailure(outcome)
            void latestSessionSeq(sessionId)
              .then((latest) => {
                if (ownsView() && typeof latest === 'number' && Number.isFinite(latest)) {
                  eventCursor.current = Math.max(eventCursor.current, latest)
                }
              })
              .catch(() => undefined)
          }
        }
      } catch {
        // Keep the optimistic view; the next refresh will retry.
        if (ownsView()) {
          setRunningSession(null)
          setTurnStartedAt(null)
          setTurnFailure(outcome)
        }
      }
      await reloadSessions().catch(() => undefined)
      if (ownsView()) {
        await refreshRail(sessionId)
        await refreshContext(sessionId, finalModel)
        if (failure) setError(failure)
      }
      return failure
    },
    [
      current,
      model,
      reloadSessions,
      refreshRail,
      refreshContext,
      writeDetail,
      writeTimeline,
      clearTimeline,
      appendTimeline,
      claimRun,
      releaseRun,
      attach,
    ],
  )

  // Second line of defence for a settled view. If the terminal ledger row is
  // already on screen but some IPC in the finishing path never answered, the
  // page used to stay in "running" (and keep counting) until the reader
  // switched conversations and back. Read the authoritative detail once the
  // ledger says the run is over and retire the live article here too.
  useEffect(() => {
    if (!available || !runningSession) return
    const terminal = [...turnEvents]
      .reverse()
      .find((event) => event.kind === 'turn_completed' || event.kind === 'aborted')
    if (!terminal) return
    const sessionId = runningSession
    let cancelled = false
    const check = async () => {
      try {
        const detail = await loadSession(sessionId)
        if (cancelled || !mounted.current || visibleSession.current !== sessionId) return
        if (detail.session.status === 'running') return
        if (detail.runs.some((run) => run.status === 'running')) return
        const mine = detail.runs.find((run) => run.id === terminal.runId)
        if (mine?.status === 'running') return
        writeDetail(sessionId, detail)
        clearTimeline(sessionId)
        setTurnEvents([])
        setRunningSession((value) => (value === sessionId ? null : value))
        setTurnStartedAt(null)
        setTurnFailure(terminalFailureOf(terminal))
        void latestSessionSeq(sessionId)
          .then((latest) => {
            if (mounted.current && typeof latest === 'number' && Number.isFinite(latest)) {
              eventCursor.current = Math.max(eventCursor.current, latest)
            }
          })
          .catch(() => undefined)
        void reloadSessions().catch(() => undefined)
      } catch {
        // The next tick retries; a transient read must not settle early.
      }
    }
    const timer = window.setInterval(() => void check(), 2000)
    return () => {
      cancelled = true
      window.clearInterval(timer)
    }
  }, [available, runningSession, turnEvents, writeDetail, reloadSessions, clearTimeline])

  const retry = useCallback(() => sendRef.current(lastPrompt.current), [])
  sendRef.current = send

  const exportSession = useCallback(
    async (
      format: 'html' | 'markdown' | 'json',
      options: { includeTools?: boolean; includeThinking?: boolean; overwrite?: boolean } = {},
    ): Promise<ExportReport> => {
      const sessionId = current?.session.id
      if (!sessionId) throw new Error('there is no conversation to export yet')
      return exportConversation(sessionId, format, options)
    },
    [current],
  )

  const approve = useCallback(
    async (decision: ApprovalDecision) => {
      const sessionId = current?.session.id
      const pending = lastPendingApproval(turnEvents)
      if (!sessionId || !pending) return false
      try {
        await approveRequest(sessionId, pending.id, decision)
        return true
      } catch (cause) {
        if (mounted.current) setError(describeSessionError(cause))
        return false
      }
    },
    [current, turnEvents],
  )

  const mention = useCallback(
    async (query: string): Promise<ContextEntry[]> => {
      const sessionId = current?.session.id
      if (!sessionId) return []
      try {
        return await listContext(sessionId, query)
      } catch {
        return []
      }
    },
    [current],
  )

  const steer = useCallback(
    async (text: string, context: ContextRef[] = []) => {
      const sessionId = current?.session.id
      const prompt = text.trim()
      if (!sessionId || !prompt) return false
      try {
        return await steerTurn(sessionId, prompt, context)
      } catch (cause) {
        if (mounted.current) setError(describeSessionError(cause))
        return false
      }
    },
    [current],
  )

  /**
   * Answer a question the runtime asked on its own.
   *
   * The runtime is blocked while it waits, so the answer goes straight back
   * through the host instead of queueing behind the running turn.
   */
  const answerUi = useCallback(
    async (request: UiRequest, answer: UiAnswer) => {
      const sessionId = request.sessionId || current?.session.id
      if (!sessionId || !request.id) return false
      try {
        await answerExtensionUi(sessionId, request.id, answer)
        return true
      } catch (cause) {
        if (mounted.current) setError(describeSessionError(cause))
        return false
      }
    },
    [current],
  )

  const abort = useCallback(async () => {
    const sessionId = current?.session.id
    if (!sessionId) return false
    try {
      const stopped = await abortTurn(sessionId)
      await refreshRail(sessionId)
      await refreshContext(sessionId, current?.session.model)
      return stopped
    } catch (cause) {
      if (mounted.current) setError(describeSessionError(cause))
      return false
    }
  }, [current, refreshRail, refreshContext])

  const rename = useCallback(
    async (sessionId: string, title: string) => {
      await renameSession(sessionId, title)
      await refresh()
    },
    [refresh],
  )

  const setPinned = useCallback(
    async (sessionId: string, pinned: boolean) => {
      await pinSession(sessionId, pinned)
      await refresh()
    },
    [refresh],
  )

  const setArchived = useCallback(
    async (sessionId: string, archived: boolean) => {
      await archiveSession(sessionId, archived)
      if (archived && current?.session.id === sessionId) setCurrent(null)
      await refresh()
    },
    [current, refresh],
  )

  const remove = useCallback(
    async (sessionId: string) => {
      await deleteSession(sessionId)
      if (current?.session.id === sessionId) setCurrent(null)
      await refresh()
    },
    [current, refresh],
  )

  const fork = useCallback(
    async (sessionId: string): Promise<string | null> => {
      try {
        const branch = await forkSession(sessionId)
        await reloadSessions()
        await select(branch.id)
        return branch.id
      } catch (cause) {
        if (mounted.current) setError(describeSessionError(cause))
        return null
      }
    },
    [reloadSessions, select],
  )

  const compact = useCallback(
    async (sessionId: string, keepLast: number, instructions?: string) => {
      try {
        const report = await compactSession(sessionId, keepLast, instructions)
        const detail = await loadSession(sessionId)
        // The compaction appended a marker to this conversation's ledger; the
        // original messages are untouched. Going through the cache is what
        // keeps the marker visible: a plain `setCurrent` left the old detail in
        // `details`, so switching away and back painted the pre-compaction
        // transcript and the command looked like it had never run.
        writeDetail(sessionId, detail)
        // The streamed rows of the last turn are now represented by the stored
        // messages; keeping them would draw the turn again below the divider.
        writeTimeline(sessionId, [])
        await reloadSessions()
        return report
      } catch (cause) {
        if (mounted.current) setError(describeSessionError(cause))
        return null
      }
    },
    [reloadSessions, writeDetail, writeTimeline, clearTimeline],
  )

  const pending = useMemo(() => lastPendingApproval(turnEvents), [turnEvents])

  return {
    status,
    error,
    models,
    model,
    chooseModel: setModel,
    agents,
    deleteAgent,
    syncing,
    syncModels,
    sessions,
    projects,
    current,
    turnEvents,
    pending,
    rail,
    context,
    running,
    epoch,
    turnFailure,
    turnStartedAt,
    retry,
    select,
    startNew,
    send,
    steer,
    approve,
    answerUi,
    mention,
    exportSession,
    abort,
    refresh,
    rename,
    setPinned,
    setArchived,
    remove,
    fork,
    compact,
    refreshContext,
    applySessionModel,
  }
}
