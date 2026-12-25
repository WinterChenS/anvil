// Typed access to the phase-2 chat commands.
//
// The desktop host answers these; a plain browser (or jsdom) has no session
// ledger, so every call rejects with `SessionUnavailable` and the page keeps its
// honest "not connected" state instead of inventing messages.

import { invokeHost, isTauriHost } from '../host/tauri'
import { revealExportedPath } from '../host/reveal'
import type { BrowserTabsState, WorkerInfo } from '../host/tauri'

export type { BrowserTabInfo, BrowserTabsState, WorkerInfo } from '../host/tauri'
import type { ThinkingLevel } from '../shell/thinking'

export type SessionStatus = 'idle' | 'running' | 'aborted' | 'failed' | 'archived'
export type SessionRole = 'system' | 'user' | 'assistant' | 'tool'
export type RunStatus = 'running' | 'completed' | 'aborted' | 'failed'
export type SessionEventKind =
  | 'session_started'
  | 'turn_started'
  | 'text_delta'
  | 'thinking'
  | 'message_completed'
  | 'tool_call'
  | 'tool_result'
  | 'approval_request'
  | 'approval_resolved'
  | 'usage'
  | 'error'
  | 'turn_completed'
  | 'aborted'
  | 'compacted'
  | 'context_attached'
  | 'sub_agent'
  | 'user_steer'
  | 'extension_ui'
  | 'extension_ui_resolved'
  | 'unknown'

export interface SessionSummary {
  id: string
  runtimeId: string
  title: string
  status: SessionStatus
  nativeId: string
  model: string
  projectPath: string
  /** Agent slug the session was opened with; empty when it runs a plain model. */
  agentId?: string
  /** Session this one was branched from; empty for a session started anew. */
  parentId: string
  /** Message `seq` in the parent the branch was taken at; `0` without one. */
  branchAt: number
  pinned: boolean
  archived: boolean
  messageCount: number
  createdAt: string
  updatedAt: string
  preview: string
}

/** One directory the history panel groups sessions by. */
export interface ProjectSummary {
  path: string
  name: string
  sessionCount: number
  lastUpdated: string
}

/** What kind of context an `@` reference points at. */
export type ContextKind = 'file' | 'dir' | 'skill'

export interface ContextRef {
  kind: ContextKind
  path: string
  label?: string
}

/** One entry in the composer's `@` list. */
export interface ContextEntry {
  path: string
  relative: string
  kind: ContextKind
  bytes: number
}

/** A reference after the host resolved it. */
export interface ResolvedRef {
  kind: ContextKind
  path: string
  label?: string
  bytes: number
  chars: number
  truncated: boolean
  outsideRoot: boolean
}

/** One approval question raised by a blocked run. */
export interface ApprovalRequest {
  id: string
  sessionId: string
  runId: string
  kind: string
  title: string
  detail: string
  createdAt: string
}

export type ApprovalDecision = 'allow' | 'deny' | 'cancel'

/** One row of the right rail's execution pane. */
export interface RailExec {
  turn: number
  runId: string
  tool: string
  label: string
  status: 'done' | 'failed' | 'running' | 'no_result'
  seq: number
  at: string
}

/** A file a turn wrote; the path is always inside the project. */
export interface RailArtifact {
  path: string
  relative: string
  bytes: number
  turn: number
  runId: string
  seq: number
  touches: number
  ext: string
}

/** A cited URL; `number` is the marker that appears in the transcript. */
export interface RailSource {
  number: number
  url: string
  host: string
  turn: number
  runId: string
  origin: string
}

/** A file, folder or skill the user attached to a turn. */
export interface RailReference {
  path: string
  label: string
  /** `file`, `dir`, `image` or `skill`. */
  kind: string
  turn: number
  runId: string
  bytes: number
  truncated: boolean
  outsideRoot: boolean
  touches: number
}

export interface RailTurn {
  turn: number
  runId: string
  status: string
  startedAt: string
  endedAt: string
  calls: number
}

export interface RailUsage {
  input: number
  output: number
  cacheRead: number
  cacheWrite: number
  cost: number
  events: number
}

/** The local page the browser pane may render, and its sandbox. */
export interface RailPage {
  relative: string
  /** Empty string means: no scripts, no forms, no same-origin, no navigation. */
  sandbox: string
  html: string
  bytes: number
}

export interface RailBrowser {
  state: 'local' | 'unavailable'
  reason: string
  page?: RailPage
}

/** Everything the four rail panes render, for one session. */
/** One step of a child agent's own transcript. */
/** A picture a runtime put in a message, base64 as delivered by pi. */
export interface PiImage {
  data: string
  mimeType: string
}

/** One layered model value with the exact source that produced it. */
export interface ModelValueView {
  value?: string
  /** Stable backend source value, e.g. `explicit_tool_arg`, `parent_inheritance`. */
  source: string
  raw?: string
}

/** One upstream-reported model identity (`provider` and `model` kept separate). */
export interface ReportedModelView {
  provider: string
  model: string
  /** Stable backend source value, e.g. `upstream_result`, `child_session_assistant`. */
  source: string
  observedAtMs?: number
}

/** Host-observed child assistant model metadata (never prompt/output/thinking text). */
export interface AssistantObservationView {
  provider: string
  model: string
  thinking?: string
  assistantTurn: number
  source: string
  observedAtMs?: number
  firstObserved?: boolean
}

/** Bounded streamed child progress metadata (PI-SUBAGENT-07 opt-in capability). */
export interface ChildProgressView {
  toolCount?: number
  turnCount?: number
  tokens?: number
  currentTool?: string
  activityState?: string
  recentTools?: string[]
  observedAtMs?: number
}

/** Layered model/thinking evidence for one child. */
export interface ChildModelEvidenceView {
  index: number
  agent?: string
  requestedModel: ModelValueView
  requestedThinking: ModelValueView
  effectiveModel?: ReportedModelView
  effectiveThinking?: ModelValueView
  launchModel?: string
  launchThinking?: string
  resolvedModel?: ReportedModelView
  observedAssistant?: AssistantObservationView[]
  conflicts?: string[]
  late?: boolean
  requestedVsReported?: string
  thinkingVsRequested?: string
  status?: string
  progress?: ChildProgressView
}

/** Layered model/thinking evidence for a run, from events or the host status read. */
export interface ModelEvidenceView {
  requestedModel?: ModelValueView
  requestedThinking?: ModelValueView
  effectiveModel?: ReportedModelView
  effectiveThinking?: ModelValueView
  launchModel?: string
  launchThinking?: string
  resolvedModel?: ReportedModelView
  observedAssistant?: AssistantObservationView[]
  modelStatus?: string
  children?: ChildModelEvidenceView[]
  conflicts?: string[]
  late?: boolean
  lateObservations?: string[]
  status?: string
}

export type NativeRunMode = 'sync' | 'async' | string

/** Host-owned native run status for one session, as read by the chat panel. */
export interface NativeRunView {
  runId: string
  toolCallId?: string
  mode: NativeRunMode
  operation: string
  agents: string[]
  requested: { model?: string; thinking?: string; timeoutMs?: number }
  state: string
  stateReason?: string
  requiresUserAction: boolean
  createdAtMs: number
  hostDeadlineAtMs: number
  deadlineSource: string
  lastObservedAtMs?: number
  nativeNotifyObservedAtMs?: number
  deliveryChannel?: string
  deliveredAtMs?: number
  label?: string
  hasParent: boolean
  hasRunner: boolean
  modelEvidence?: ModelEvidenceView
  statusSource: string
  supportedControls: string[]
  steerSupported: boolean
  steerModes?: string[]
  explicitResumeSupported?: boolean
}

export type NativeControlAction = 'stop' | 'interrupt' | 'resume' | 'steer'

/** Optional trusted-UI input for steer/targeted stop/explicit resume. */
export interface NativeControlInput {
  mode?: string
  message?: string
  targetIndex?: number
  childId?: string
  newRunId?: string
}

/** Steer receipt: host applied + observed upstream delivery, never compliance. */
export interface NativeSteerReceiptView {
  requestId: string
  mode: string
  modeSource: string
  requestedTargetIndex?: number
  deliveryStatus: 'delivered' | 'queued' | 'failed' | 'pending' | 'unknown' | string
  targetStates?: { index: number; state: string }[]
  runtimeState: string
  receiptIsCompliance: boolean
  observedAtMs: number
}

/** Receipt for one trusted-UI native run control. */
export interface NativeControlReceipt {
  action: string
  runId: string
  newRunId?: string
  phase: 'applied' | 'planned' | string
  state: string
  started: boolean
  detail: string
  deliveryStatus?: string
  steer?: NativeSteerReceiptView
  upstreamControl?: string
  targetIndex?: number
  childId?: string
  termination?: {
    verifiedBeforeSignal: boolean
    alreadyGone: boolean
    signaled: boolean
    gone: boolean
    usedSigkill: boolean
    detail: string
  }
  resumePlan?: {
    previousRunId: string
    newRunId: string
    ownerSession: string
    agents: string[]
    hostDeadlineAtMs: number
    deadlineSource: string
    approvalId: string
  }
}

export interface RailSubAgentStep {
  kind: 'text' | 'tool' | 'tool_result' | 'image' | string
  text?: string
  channel?: 'answer' | 'thinking' | string
  name?: string
  args?: unknown
  ok?: boolean | null
  output?: unknown
  /** Present when `kind === "image"`. */
  image?: PiImage
}

/** A delegated child agent, folded by the host from its observations. */
export interface RailSubAgent {
  id: string
  name: string
  task: string
  model: string
  status: 'pending' | 'running' | 'waiting' | 'completed' | 'failed' | 'interrupted' | string
  step?: number
  /** 1-based turn that delegated it. */
  turn: number
  runId: string
  steps: RailSubAgentStep[]
  result: string
  error: string
  usage?: Record<string, unknown>
  /** Normalized explicit mode from the PI-SUBAGENT-05 payload; absent for legacy rows. */
  mode?: string
  modeSource?: string
  operation?: string
  /** Native run id from the adapter payload (distinct from the turn `runId`). */
  nativeRunId?: string
  toolCallId?: string
  requestedModel?: ModelValueView
  requestedThinking?: ModelValueView
  modelEvidence?: ModelEvidenceView
  source?: string
  notification?: boolean
  terminalReason?: string
  timedOut?: boolean
  asyncReceipt?: boolean
  progress?: ChildProgressView
}

export interface RailView {
  turns: RailTurn[]
  exec: RailExec[]
  artifacts: RailArtifact[]
  sources: RailSource[]
  /** Files, folders and skills the user attached, per turn. */
  references: RailReference[]
  /** Delegated child agents, one row per agent. */
  subagents: RailSubAgent[]
  usage?: RailUsage
  browser: RailBrowser
  /** Paths a turn named outside the project: counted, never listed. */
  outsidePaths: number
  empty: boolean
}

/** One written export. */
export interface ExportReport {
  path: string
  root: string
  fileName: string
  bytes: number
  sha256: string
  format: string
  messages: number
  runs: number
  toolRows: number
  toolsIncluded: boolean
}

/** What one compaction did. */
export interface CompactReport {
  collapsed: number
  kept: number
  summarySeq: number
  /** The runtime had nothing to fold (small context, or just compacted). */
  skipped?: boolean
}

export interface SessionMessage {
  id: string
  sessionId: string
  runId?: string
  role: SessionRole
  text: string
  seq: number
  createdAt: string
  meta?: Record<string, unknown>
}

export interface SessionRun {
  id: string
  sessionId: string
  status: RunStatus
  startedAt: string
  endedAt?: string
  error?: string
  prompt: string
}

export interface SessionDetail {
  session: SessionSummary
  messages: SessionMessage[]
  runs: SessionRun[]
}

export interface SessionPage {
  sessions: SessionSummary[]
  nextCursor?: string
  total: number
}

export interface SessionEvent {
  sessionId: string
  runId: string
  seq: number
  kind: SessionEventKind
  at: string
  payload: Record<string, unknown>
}

export interface SendReport {
  runId: string
  status: RunStatus
  error?: string
  message?: SessionMessage
  eventCount: number
}

/** Marker error so callers can tell "no host" from a real failure. */
export class SessionUnavailable extends Error {
  constructor() {
    super('the session ledger is only available inside the desktop host')
    this.name = 'SessionUnavailable'
  }
}

/**
 * The host reports failures as `{code, message}` JSON; anything else is passed
 * through unchanged so a transport error is never swallowed.
 */
export function describeSessionError(error: unknown): string {
  if (typeof error === 'string') {
    const start = error.indexOf('{')
    if (start >= 0) {
      try {
        const parsed = JSON.parse(error.slice(start)) as { code?: string; message?: string }
        if (parsed.message) return parsed.code ? `${parsed.code}: ${parsed.message}` : parsed.message
      } catch {
        // Not the host shape; keep the raw text.
      }
    }
    return error
  }
  if (error instanceof Error) return error.message
  return String(error)
}

function hostCall<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  if (!isTauriHost()) return Promise.reject(new SessionUnavailable())
  return invokeHost<T>(command, args)
}

export function listSessions(input?: {
  runtimeId?: string
  projectPath?: string
  includeArchived?: boolean
  search?: string
  limit?: number
  cursor?: string
}): Promise<SessionPage> {
  // One `query` argument, mirroring the host's `SessionQuery`: the same filters
  // travel together, and an absent field means "no filter" on both sides.
  return hostCall<SessionPage>('session_list', { query: input ?? {} })
}

/** The directories the history panel groups sessions by. */
export function listProjects(): Promise<ProjectSummary[]> {
  return hostCall<ProjectSummary[]>('session_projects')
}

/**
 * Remove a workspace binding from the project index.
 *
 * Conversations filed under it are detached and the workspace disappears from
 * the picker, but no local folder or file is deleted.
 */
export function unbindProject(path: string): Promise<number> {
  return hostCall<number>('session_unbind_project', { path })
}

/** Branch a session at one message; the branch is a new session. */
export function forkSession(sessionId: string, uptoSeq?: number): Promise<SessionSummary> {
  return hostCall<SessionSummary>('session_fork', { sessionId, uptoSeq })
}

/** Fold all but the last `keepLast` messages into one summary row. */
export function compactSession(
  sessionId: string,
  keepLast: number,
  instructions?: string,
): Promise<CompactReport> {
  return hostCall<CompactReport>('session_compact', { sessionId, keepLast, instructions })
}

export function loadSession(sessionId: string): Promise<SessionDetail> {
  return hostCall<SessionDetail>('session_detail', { sessionId })
}

/** Incremental poll of the ledger; `afterSeq: 0` returns the whole stream. */
export function loadSessionEvents(
  sessionId: string,
  afterSeq = 0,
  runId?: string,
): Promise<SessionEvent[]> {
  return hostCall<SessionEvent[]>('session_events', {
    sessionId,
    afterSeq,
    ...(runId ? { runId } : {}),
  })
}

/** Latest event sequence in one session, so a fresh view starts at the tail. */
export function latestSessionSeq(sessionId: string): Promise<number> {
  return hostCall<number>('session_latest_seq', { sessionId })
}

export function openSession(input: {
  runtimeId: string
  model: string
  cwd?: string
  title?: string
  /** When set, the host opens the session with this agent's saved persona. */
  agentId?: string
}): Promise<SessionSummary> {
  return hostCall<SessionSummary>('session_open', {
    runtimeId: input.runtimeId,
    model: input.model,
    cwd: input.cwd,
    title: input.title,
    agentId: input.agentId,
  })
}

/**
 * How far the user trusts the workspace for one turn.
 *
 * `full` reads paths outside the project without raising an approval card; the
 * other modes keep the per-path question. It travels with the send rather than
 * being stored on the session, because "I trust this folder" is a decision about
 * what to run now, not a permanent property of the conversation.
 */
export type PermissionMode = 'readonly' | 'medium' | 'high' | 'full'

/**
 * How hard the runtime should think on this turn.
 *
 * The list itself lives in `shell/thinking`, because the bot editor offers the
 * same flag: two copies would be two chances to disagree about what pi accepts.
 */
export type { ThinkingLevel } from '../shell/thinking'
export { THINKING_LEVELS } from '../shell/thinking'

export function sendTurn(
  sessionId: string,
  text: string,
  context: ContextRef[] = [],
  permission: PermissionMode = 'medium',
  thinking: ThinkingLevel | undefined = undefined,
): Promise<SendReport> {
  return hostCall<SendReport>('session_send', { sessionId, text, context, permission, thinking })
}

/** Answer one approval card; the waiting run continues or gives up. */
export function approveRequest(
  sessionId: string,
  approvalId: string,
  decision: ApprovalDecision,
): Promise<void> {
  return hostCall<void>('session_approve', { sessionId, approvalId, decision })
}

/** Write one conversation to the application's export folder. */
export function exportConversation(
  sessionId: string,
  format: 'html' | 'markdown' | 'json',
  options: { includeTools?: boolean; includeThinking?: boolean; overwrite?: boolean } = {},
): Promise<ExportReport> {
  return hostCall<ExportReport>('session_export', {
    sessionId,
    format,
    includeTools: options.includeTools ?? false,
    includeThinking: options.includeThinking ?? true,
    overwrite: options.overwrite ?? false,
  })
}

/**
 * Show an exported file in the system file manager.
 *
 * The export lands under the app's own data folder, which is honest but hard to
 * find; the reveal is how the success message stops being just a path.
 */
export function revealExportedFile(path: string): Promise<void> {
  return revealExportedPath(path)
}

/** The right rail's four panes, derived from the session's own ledger. */
export function loadRail(sessionId: string): Promise<RailView> {
  return hostCall<RailView>('session_rail', { sessionId })
}

/** One file read for the preview pane. */
export interface FilePreview {
  path: string
  name: string
  /** `image`, `markdown`, `html`, `table`, `word`, `pdf`, `text` or `binary`. */
  kind: string
  bytes: number
  text?: string
  /** A data URL: pictures, PDFs, spreadsheets and docx travel as bytes. */
  data?: string
  truncated: boolean
  tooLarge: boolean
}

/** Read one file of the session's project. Outside the project is refused. */
export function previewFile(sessionId: string, path: string): Promise<FilePreview> {
  return hostCall<FilePreview>('file_preview', { sessionId, path })
}

/**
 * Read one file by its own absolute path.
 *
 * An answer names files the session never wrote: a note it read, a report it
 * left in the reader's home folder. There is no project to confine those to, so
 * the host takes the path as written — and refuses anything that is not an
 * existing file.
 */
export function pathPreview(path: string): Promise<FilePreview> {
  return hostCall<FilePreview>('path_preview', { path })
}

/** Files and directories the composer may offer, confined to the project. */
export function listContext(
  sessionId: string,
  query = '',
  limit = 30,
): Promise<ContextEntry[]> {
  return hostCall<ContextEntry[]>('session_context_list', { sessionId, query, limit })
}

export function abortTurn(sessionId: string): Promise<boolean> {
  return hostCall<boolean>('session_abort', { sessionId })
}

/**
 * Write a message into the turn that is streaming right now.
 *
 * `false` means there was nothing live to steer, so the caller keeps the text
 * instead of losing it into a pipe nobody reads.
 */
/** The runtime's own estimate of how full this session's context is. */
export interface ContextUsage {
  tokens: number | null
  contextWindow: number
  percent: number | null
}

export function sessionContext(sessionId: string): Promise<ContextUsage | null> {
  return hostCall<ContextUsage | null>('session_context', { sessionId })
}

export function steerTurn(
  sessionId: string,
  text: string,
  context: ContextRef[] = [],
): Promise<boolean> {
  return hostCall<boolean>('session_steer', { sessionId, text, context })
}

/** A question the runtime asked on its own, waiting for an answer. */
export interface UiRequest {
  id: string
  sessionId?: string
  runId?: string
  /** `select`, `confirm`, `input`, `editor`, or a fire-and-forget method. */
  method: string
  title: string
  message: string
  options: string[]
  placeholder: string
  prefill: string
  notifyType: string
  timeoutMs?: number
  createdAt: string
}

/** The user's answer to a runtime question. */
export interface UiAnswer {
  value?: string
  confirmed?: boolean
  cancelled?: boolean
}

/**
 * Answer a question the runtime asked on its own.
 *
 * The runtime is blocked until the answer arrives, so this must not wait for
 * the run to finish.
 */
export function answerExtensionUi(
  sessionId: string,
  requestId: string,
  answer: UiAnswer,
): Promise<void> {
  return hostCall<void>('session_extension_ui', { sessionId, requestId, answer })
}

export function renameSession(sessionId: string, title: string): Promise<void> {
  return hostCall<void>('session_rename', { sessionId, title })
}

/** Retarget an existing session to a new model without starting a new one. */
export function setSessionModel(sessionId: string, model: string): Promise<void> {
  return hostCall<void>('session_set_model', { sessionId, model })
}

/**
 * Move a conversation into another project, or out of one when `path` is empty.
 * The ledger keeps the conversation; only the grouping key changes.
 */
export function setSessionProject(sessionId: string, path: string): Promise<void> {
  return hostCall<void>('session_set_project', { sessionId, path })
}

export function pinSession(sessionId: string, pinned: boolean): Promise<void> {
  return hostCall<void>('session_pin', { sessionId, pinned })
}

export function archiveSession(sessionId: string, archived: boolean): Promise<void> {
  return hostCall<void>('session_archive', { sessionId, archived })
}

export function deleteSession(sessionId: string): Promise<void> {
  return hostCall<void>('session_delete', { sessionId })
}

/**
 * Text carried by a batch of events, in ledger order.
 *
 * Exported because the merge is the part worth testing: a poll that overlaps
 * with the previous one must not duplicate a token, and an event that is not a
 * delta must not contribute text.
 */
export function mergeDeltaText(events: SessionEvent[], previous: string): string {
  const added = events
    .filter((event) => event.kind === 'text_delta')
    .map((event) => (typeof event.payload.delta === 'string' ? event.payload.delta : ''))
    .join('')
  return previous + added
}

/** Highest sequence number in a batch, so the next poll resumes after it. */
export function latestSeq(events: SessionEvent[], fallback: number): number {
  return events.reduce((highest, event) => (event.seq > highest ? event.seq : highest), fallback)
}

/** Open a page in the right pane's browser (a real webview, not a frame). */
export function browserOpen(url: string, tabId?: string): Promise<void> {
  return hostCall<void>('browser_open', tabId ? { url, tabId } : { url })
}

/** Read the pane browser's current tab strip. */
export function browserTabs(): Promise<BrowserTabsState> {
  return hostCall<BrowserTabsState>('browser_tabs')
}

/** Open a new active tab, blank when no URL is given. */
export function browserTabNew(url?: string): Promise<BrowserTabsState> {
  return hostCall<BrowserTabsState>('browser_tab_new', url ? { url } : {})
}

/** Make one tab the active one. */
export function browserTabSelect(id: string): Promise<BrowserTabsState> {
  return hostCall<BrowserTabsState>('browser_tab_select', { id })
}

/** Close one tab; the host picks its neighbour when it was active. */
export function browserTabClose(id: string): Promise<BrowserTabsState> {
  return hostCall<BrowserTabsState>('browser_tab_close', { id })
}

/**
 * Open a file the turn wrote in the pane, as the page it is.
 *
 * The host answers with the `file://` URL it used, so the address bar names what
 * is on screen. Only an HTML artifact goes this way: the pane's browser runs the
 * file's own scripts and resolves its relative stylesheets and images, which a
 * sandboxed preview cannot — and should not — do.
 */
export function browserOpenFile(path: string): Promise<string> {
  return hostCall<string>('browser_open_path', { path })
}

/** Place the native view over the pane's content rect; zero parks it. */
export function browserBounds(bounds: { x: number; y: number; w: number; h: number }): Promise<void> {
  return hostCall<void>('browser_bounds', bounds)
}

export function browserClose(): Promise<void> {
  return hostCall<void>('browser_close')
}

export function browserAction(method: 'back' | 'forward' | 'reload'): Promise<void> {
  return hostCall<void>('browser_action', { method })
}

/**
 * Scroll the pane's page by `dy` CSS pixels.
 *
 * A wheel goes to the focused window, not the one under the cursor, so a pane
 * whose page never took focus has to forward the gesture. See `browser_scroll`
 * on the host.
 */
export function browserScroll(dy: number): Promise<void> {
  return hostCall<void>('browser_scroll', { dy })
}

/** Background workers currently running for one conversation. */
export function workerOverview(sessionId?: string): Promise<WorkerInfo[]> {
  return hostCall<WorkerInfo[]>('worker_overview', sessionId ? { sessionId } : {})
}

/**
 * Read host-owned native sub-agent run status for the current session.
 *
 * With `runId` + `reattach: true` the host performs one bounded authoritative
 * observation for a live run; without it the call is a read-only status read.
 * Legacy mode returns an empty list so the untouched legacy panel stays quiet.
 */
export function nativeSubagentStatus(
  sessionId: string,
  options: { runId?: string; reattach?: boolean } = {},
): Promise<NativeRunView[]> {
  const args: Record<string, unknown> = { sessionId }
  if (options.runId) args.runId = options.runId
  if (options.reattach) args.reattach = true
  return hostCall<NativeRunView[]>('native_subagents_status', args)
}

/**
 * Send one explicit trusted-UI control for a same-session native run. The
 * caller must already have collected the user's confirmation and passes a
 * fresh one-shot approval id; the host re-validates everything.
 */
export function nativeSubagentControl(input: {
  sessionId: string
  runId: string
  action: NativeControlAction
  approvalId: string
  confirm: boolean
  newRunId?: string
  mode?: string
  message?: string
  targetIndex?: number
  childId?: string
}): Promise<NativeControlReceipt> {
  const args: Record<string, unknown> = {
    sessionId: input.sessionId,
    runId: input.runId,
    action: input.action,
    approvalId: input.approvalId,
    confirm: input.confirm,
  }
  if (input.newRunId) args.newRunId = input.newRunId
  if (input.mode) args.mode = input.mode
  if (input.message) args.message = input.message
  if (typeof input.targetIndex === 'number') args.targetIndex = input.targetIndex
  if (input.childId) args.childId = input.childId
  return hostCall<NativeControlReceipt>('native_subagents_control', args)
}

// ---- observability / audit -------------------------------------------------

/** One day's token totals, straight from `usage` events in the ledger. */
export interface AuditUsageDay {
  date: string
  input: number
  output: number
  cached: number
  cost: number
  calls: number
}

export interface AuditShare {
  label: string
  tokens: number
  calls: number
  /** Input tokens the provider served from its prompt cache. */
  cached: number
}

export interface AuditTotals {
  tokens: number
  input: number
  output: number
  cached: number
  cost: number
  calls: number
  tools: number
  /** False when no runtime reported token counters: show "—", not "0". */
  reported: boolean
}

export interface AuditTrace {
  id: string
  session_id: string
  session: string
  model: string
  agent: string
  steps: number
  tokens: number
  started_at: string
  duration_ms: number
  state: 'warn' | 'success' | 'failed'
}

export interface AuditExecution {
  at: string
  action: string
  subject: string
  session: string
  model: string
  ok: boolean | null
  duration_ms: number | null
}

export interface AuditReport {
  period: string
  since: string
  today: string
  usage: {
    days: AuditUsageDay[]
    by_model: AuditShare[]
    by_agent: AuditShare[]
    totals: AuditTotals
  }
  traces: AuditTrace[]
  executions: AuditExecution[]
}

export type AuditPeriod = '7' | '30' | 'month'

/** Read the real usage/trace/execution view from the session ledger. */
export function sessionAudit(period: AuditPeriod = '7'): Promise<AuditReport> {
  return hostCall<AuditReport>('session_audit', { period })
}

export interface AuditExportReport {
  path: string
  rows: number
}

/** Write the execution log as a CSV beside the ledger. */
export function exportSessionAudit(
  period: AuditPeriod = '30',
  mask = true,
): Promise<AuditExportReport> {
  return hostCall<AuditExportReport>('session_audit_export', { period, mask })
}
