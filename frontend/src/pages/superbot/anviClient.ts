// Client for the trusted Anvi UI host commands (ANVI-ARCH-06).
//
// Two commands only: `anvi_ui_snapshot` reads a bounded, value-free window of
// the persisted Anvi workspace (events, plan, audit, files, read-only browser
// session state), and `anvi_ui_command` applies one whitelisted workspace
// action (list / read / write / plan.get). Login credential submission and
// approval decisions deliberately keep their existing
// `superbot_submit_credential` / `superbot_command` paths.
//
// `anvil://anvi-changed` is an invalidation signal only: its payload is
// ignored and a fresh snapshot is read instead. The parser never trusts an
// unchecked object; missing fields (older hosts) fall back to safe empty
// defaults while present fields are validated strictly.

import { invokeHost, listenHost, isTauriHost } from '../../host/tauri'

export const ANVI_CHANGED_EVENT = 'anvil://anvi-changed'

const MAX_PARSE_EVENTS = 500
const MAX_PARSE_AUDIT = 500
const MAX_PARSE_FILES = 500
const MAX_PARSE_SKILLS = 100
const MAX_PARSE_TASKS = 200
const MAX_PARSE_ACTIONS = 100
const MAX_PARSE_SUBAGENTS = 32
const MAX_PARSE_SUBAGENT_RECENT_TOOLS = 16
const MAX_PARSE_PLAN_STEPS = 50
const MAX_ID_CHARS = 256
const MAX_TITLE_CHARS = 512
const MAX_SUMMARY_CHARS = 4096
const MAX_PAYLOAD_JSON_CHARS = 16 * 1024
const MAX_READ_CONTENT_CHARS = 40 * 1024
const MAX_WRITE_CONTENT_CHARS = 32 * 1024
const MAX_PATH_CHARS = 200
const MAX_MODEL_ERROR_CHARS = 200
const MAX_PAYLOAD_DEPTH = 6

/** One persisted Anvi collaboration event, redacted and bounded by the host. */
export interface AnviUiEvent {
  seq: number
  kind: string
  agent: string
  at: number
  taskId: string | null
  sessionId: string | null
  summary: string
  /** Bounded, redacted payload object; rendered as plain text only. */
  payload: Record<string, unknown>
  untrusted: boolean
  redacted: boolean
}

/** One persisted audit entry (`audit.jsonl`), display-safe fields only. */
export interface AnviUiAuditEntry {
  seq: number
  id: string
  at: number
  agent: string
  taskId: string | null
  tool: string
  risk: string
  decision: string
  grantId: string | null
  argsSummary: string
  resultSummary: string
  untrustedContext: boolean
}

/** One workspace file entry (relative path, size and mtime only). */
export interface AnviUiFile {
  path: string
  bytes: number
  updatedAt: number
}

export interface AnviUiPlanStep {
  id: string
  title: string
  status: string
  note: string
}

export interface AnviUiPlan {
  id: string
  goal: string
  status: string
  steps: AnviUiPlanStep[]
  createdAt: number
  updatedAt: number
}

export interface AnviUiPlanProgress {
  total: number
  done: number
  doing: number
  todo: number
  blocked: number
  skipped: number
  percent: number
}

export interface AnviUiSkill {
  path: string
  name: string
  description: string
}

export interface AnviUiWorkspace {
  id: string
  title: string
  status: string
  memoryFile: string
  updatedAt: number
  plan: AnviUiPlan
  planProgress: AnviUiPlanProgress
  skills: AnviUiSkill[]
}

/** Read-only owned browser session state; never the user's shared active tab. */
export interface AnviUiBrowser {
  sessionId: string
  tabId: string | null
  profile: string | null
  url: string
  title: string
  state: string
  activationStatus: string | null
  authState: string | null
  updatedAt: number
}

/** One task record from `tasks.json`, bounded to display fields. */
export interface AnviUiTask {
  id: string
  status: string
  title: string
  detail: string
  agent: string | null
  updatedAt: number
}

/** One supervisor/auth action mirrored into the workspace event log. */
export interface AnviUiSupervisorAction {
  seq: number
  kind: string
  summary: string
}

/** Bounded live progress from the native child model evidence (no raw output). */
export interface AnviUiSubagentProgress {
  toolCount: number | null
  turnCount: number | null
  currentTool: string | null
  activityState: string | null
  recentTools: string[]
  observedAt: number | null
}

/** One bounded subagent process row (agents.json merged with native status). */
export interface AnviUiSubagent {
  agentId: string
  role: string
  nativeRole: string
  goalSummary: string
  state: string
  runId: string | null
  createdAt: number
  updatedAt: number
  resultSummary: string | null
  error: string | null
  /** Native lifecycle state for the same run id; null when unknown. */
  nativeState: string | null
  /** Effective/resolved/requested model id for the same run id; null if unknown. */
  model: string | null
  progress: AnviUiSubagentProgress | null
  /** True only when merged with a real native lifecycle status. */
  nativeObserved: boolean
}

/** States that end a subagent run; an active row is anything else. */
const TERMINAL_AGENT_STATES = new Set([
  'completed',
  'failed',
  'stopped',
  'interrupted',
  'cancelled',
  'timed_out',
])

/**
 * Effective display status for one subagent row: a terminal persisted state
 * wins, otherwise a terminal native lifecycle state wins, otherwise the
 * persisted state (so a stale `running` record never hides a terminal run).
 */
export function anviSubagentStatus(agent: AnviUiSubagent): string {
  if (TERMINAL_AGENT_STATES.has(agent.state)) return agent.state
  if (agent.nativeState && TERMINAL_AGENT_STATES.has(agent.nativeState)) {
    return agent.nativeState
  }
  return agent.state
}

export function anviSubagentActive(agent: AnviUiSubagent): boolean {
  const status = anviSubagentStatus(agent)
  return status === 'starting' || status === 'running' || status === 'pending'
}

export function anviSubagentActiveCount(subagents: AnviUiSubagent[]): number {
  return subagents.filter(anviSubagentActive).length
}

export interface AnviUiSnapshot {
  generatedAt: number
  initialized: boolean
  workspaceError: string | null
  latestEventSeq: number
  latestAuditSeq: number
  events: AnviUiEvent[]
  audit: AnviUiAuditEntry[]
  auditSkipped: number
  browser: AnviUiBrowser | null
  tasks: AnviUiTask[]
  subagents: AnviUiSubagent[]
  /** False when an older host omits the additive `subagents` field. */
  subagentsAvailable: boolean
  files: AnviUiFile[]
  supervisorActions: AnviUiSupervisorAction[]
  truncated: boolean
  hasMore: boolean
  workspace: AnviUiWorkspace | null
}

export interface AnviUiSnapshotRequest {
  afterEventSeq?: number
  afterAuditSeq?: number
}

export type AnviUiCommand =
  | { action: 'workspace.list' }
  | { action: 'workspace.read'; path: string }
  | { action: 'workspace.write'; path: string; content: string }
  | { action: 'plan.get' }

export interface AnviUiWorkspaceListResult {
  ok: true
  action: 'workspace.list'
  files: AnviUiFile[]
  truncated: boolean
}

export interface AnviUiWorkspaceReadResult {
  ok: true
  action: 'workspace.read'
  path: string
  content: string
  bytes: number
  truncated: boolean
  limit: number
}

export interface AnviUiWorkspaceWriteResult {
  ok: true
  action: 'workspace.write'
  path: string
  bytes: number
  eventSeq: number
  auditId: string
}

export interface AnviUiPlanResult {
  ok: true
  action: 'plan.get'
  plan: AnviUiPlan
  planProgress: AnviUiPlanProgress
  truncated: boolean
}

export type AnviUiCommandResult =
  | AnviUiWorkspaceListResult
  | AnviUiWorkspaceReadResult
  | AnviUiWorkspaceWriteResult
  | AnviUiPlanResult

/** Safe defaults used before the first host read and by older hosts. */
export function emptyAnviUiSnapshot(): AnviUiSnapshot {
  return {
    generatedAt: 0,
    initialized: false,
    workspaceError: null,
    latestEventSeq: 0,
    latestAuditSeq: 0,
    events: [],
    audit: [],
    auditSkipped: 0,
    browser: null,
    tasks: [],
    subagents: [],
    subagentsAvailable: false,
    files: [],
    supervisorActions: [],
    truncated: false,
    hasMore: false,
    workspace: null,
  }
}

export function emptyAnviUiPlan(): AnviUiPlan {
  return { id: 'plan-1', goal: '', status: 'active', steps: [], createdAt: 0, updatedAt: 0 }
}

export function emptyAnviUiPlanProgress(): AnviUiPlanProgress {
  return { total: 0, done: 0, doing: 0, todo: 0, blocked: 0, skipped: 0, percent: 0 }
}

function invalid(detail: string): Error {
  return new Error(`anvi ui snapshot: ${detail}`)
}

function record(value: unknown, label: string): Record<string, unknown> {
  if (!value || typeof value !== 'object' || Array.isArray(value)) {
    throw invalid(`${label} must be an object`)
  }
  return value as Record<string, unknown>
}

function boundedText(value: string, label: string, max: number): string {
  if (value.length > max) throw invalid(`${label} exceeds ${max} characters`)
  return value
}

function requiredString(
  raw: Record<string, unknown>,
  key: string,
  label: string,
  max = MAX_SUMMARY_CHARS,
): string {
  const value = raw[key]
  if (typeof value !== 'string') throw invalid(`${label}.${key} must be a string`)
  return boundedText(value, `${label}.${key}`, max)
}

function optionalString(
  raw: Record<string, unknown>,
  key: string,
  label: string,
  max = MAX_SUMMARY_CHARS,
): string | null {
  const value = raw[key]
  if (value === undefined || value === null) return null
  if (typeof value !== 'string') throw invalid(`${label}.${key} must be a string or null`)
  return boundedText(value, `${label}.${key}`, max)
}

function optionalStringDefault(
  raw: Record<string, unknown>,
  key: string,
  label: string,
  fallback: string,
  max = MAX_SUMMARY_CHARS,
): string {
  const value = raw[key]
  if (value === undefined) return fallback
  if (typeof value !== 'string') throw invalid(`${label}.${key} must be a string`)
  return boundedText(value, `${label}.${key}`, max)
}

function optionalBooleanDefault(
  raw: Record<string, unknown>,
  key: string,
  label: string,
  fallback: boolean,
): boolean {
  const value = raw[key]
  if (value === undefined) return fallback
  if (typeof value !== 'boolean') throw invalid(`${label}.${key} must be a boolean`)
  return value
}

function nonNegativeInteger(value: unknown, label: string): number {
  if (typeof value !== 'number' || !Number.isInteger(value) || value < 0) {
    throw invalid(`${label} must be a non-negative integer`)
  }
  return value
}

function requiredNonNegative(raw: Record<string, unknown>, key: string, label: string): number {
  return nonNegativeInteger(raw[key], `${label}.${key}`)
}

function optionalNonNegativeDefault(
  raw: Record<string, unknown>,
  key: string,
  label: string,
  fallback: number,
): number {
  const value = raw[key]
  if (value === undefined) return fallback
  return nonNegativeInteger(value, `${label}.${key}`)
}

function optionalNullableNonNegative(
  raw: Record<string, unknown>,
  key: string,
  label: string,
): number | null {
  const value = raw[key]
  if (value === undefined || value === null) return null
  return nonNegativeInteger(value, `${label}.${key}`)
}

function boundedArray<T>(
  raw: Record<string, unknown>,
  key: string,
  label: string,
  max: number,
  read: (entry: unknown, at: number) => T,
  fallback: T[] = [],
): T[] {
  const value = raw[key]
  if (value === undefined) return fallback
  if (!Array.isArray(value)) throw invalid(`${label}.${key} must be an array`)
  if (value.length > max) throw invalid(`${label}.${key} exceeds ${max} entries`)
  return value.map((entry, at) => read(entry, at))
}

function boundedPayload(value: unknown, label: string): Record<string, unknown> {
  if (value === undefined) return {}
  const payload = record(value, label)
  try {
    const encoded = JSON.stringify(payload)
    if (encoded.length > MAX_PAYLOAD_JSON_CHARS) {
      throw invalid(`${label} exceeds ${MAX_PAYLOAD_JSON_CHARS} characters`)
    }
  } catch (cause) {
    if (cause instanceof Error && cause.message.startsWith('anvi ui snapshot:')) throw cause
    throw invalid(`${label} must be JSON serializable`)
  }
  const walk = (node: unknown, depth: number): void => {
    if (depth > MAX_PAYLOAD_DEPTH) throw invalid(`${label} is nested too deeply`)
    if (typeof node === 'string') {
      boundedText(node, label, MAX_SUMMARY_CHARS)
      return
    }
    if (Array.isArray(node)) {
      if (node.length > 64) throw invalid(`${label} array is too long`)
      node.forEach((item) => walk(item, depth + 1))
      return
    }
    if (node && typeof node === 'object') {
      const entries = Object.entries(node as Record<string, unknown>)
      if (entries.length > 64) throw invalid(`${label} object has too many keys`)
      entries.forEach(([, item]) => walk(item, depth + 1))
      return
    }
    if (typeof node === 'number' && !Number.isFinite(node)) {
      throw invalid(`${label} contains a non-finite number`)
    }
  }
  walk(payload, 0)
  return payload
}

function readEvent(value: unknown, index: number): AnviUiEvent {
  const label = `events[${index}]`
  const raw = record(value, label)
  const kind = requiredString(raw, 'kind', label, 64)
  if (!kind) throw invalid(`${label}.kind must not be empty`)
  return {
    seq: requiredNonNegative(raw, 'seq', label),
    kind,
    agent: requiredString(raw, 'agent', label, MAX_ID_CHARS),
    at: requiredNonNegative(raw, 'at', label),
    taskId: optionalString(raw, 'taskId', label, MAX_ID_CHARS),
    sessionId: optionalString(raw, 'sessionId', label, MAX_ID_CHARS),
    summary: optionalStringDefault(raw, 'summary', label, '', MAX_SUMMARY_CHARS),
    payload: boundedPayload(raw.payload, `${label}.payload`),
    untrusted: optionalBooleanDefault(raw, 'untrusted', label, false),
    redacted: optionalBooleanDefault(raw, 'redacted', label, true),
  }
}

function readAuditEntry(value: unknown, index: number): AnviUiAuditEntry {
  const label = `audit[${index}]`
  const raw = record(value, label)
  return {
    seq: requiredNonNegative(raw, 'seq', label),
    id: requiredString(raw, 'id', label, MAX_ID_CHARS),
    at: requiredNonNegative(raw, 'at', label),
    agent: requiredString(raw, 'agent', label, MAX_ID_CHARS),
    taskId: optionalString(raw, 'taskId', label, MAX_ID_CHARS),
    tool: requiredString(raw, 'tool', label, MAX_ID_CHARS),
    risk: requiredString(raw, 'risk', label, 64),
    decision: requiredString(raw, 'decision', label, 64),
    grantId: optionalString(raw, 'grantId', label, MAX_ID_CHARS),
    argsSummary: optionalStringDefault(raw, 'argsSummary', label, '', MAX_SUMMARY_CHARS),
    resultSummary: optionalStringDefault(raw, 'resultSummary', label, '', MAX_SUMMARY_CHARS),
    untrustedContext: optionalBooleanDefault(raw, 'untrustedContext', label, false),
  }
}

function readFile(value: unknown, index: number): AnviUiFile {
  const label = `files[${index}]`
  const raw = record(value, label)
  const path = requiredString(raw, 'path', label, MAX_PATH_CHARS)
  if (!path || path.startsWith('/') || path.includes('\\') || /[\u0000-\u001f]/.test(path)) {
    throw invalid(`${label}.path is not a safe workspace path`)
  }
  if (path.split('/').some((segment) => segment === '' || segment === '.' || segment === '..')) {
    throw invalid(`${label}.path is not a safe workspace path`)
  }
  return {
    path,
    bytes: requiredNonNegative(raw, 'bytes', label),
    updatedAt: optionalNonNegativeDefault(raw, 'updatedAt', label, 0),
  }
}

function readPlanStep(value: unknown, index: number): AnviUiPlanStep {
  const label = `workspace.plan.steps[${index}]`
  const raw = record(value, label)
  return {
    id: requiredString(raw, 'id', label, MAX_ID_CHARS),
    title: requiredString(raw, 'title', label, MAX_TITLE_CHARS),
    status: requiredString(raw, 'status', label, 64),
    note: optionalStringDefault(raw, 'note', label, '', MAX_SUMMARY_CHARS),
  }
}

function readPlanProgress(value: unknown, label: string): AnviUiPlanProgress {
  if (value === undefined) return emptyAnviUiPlanProgress()
  const raw = record(value, label)
  const percent = requiredNonNegative(raw, 'percent', label)
  if (percent > 100) throw invalid(`${label}.percent must be 0 to 100`)
  return {
    total: requiredNonNegative(raw, 'total', label),
    done: requiredNonNegative(raw, 'done', label),
    doing: optionalNonNegativeDefault(raw, 'doing', label, 0),
    todo: optionalNonNegativeDefault(raw, 'todo', label, 0),
    blocked: optionalNonNegativeDefault(raw, 'blocked', label, 0),
    skipped: optionalNonNegativeDefault(raw, 'skipped', label, 0),
    percent,
  }
}

function readPlan(value: unknown, label: string): AnviUiPlan {
  if (value === undefined || value === null) return emptyAnviUiPlan()
  const raw = record(value, label)
  const steps = boundedArray<AnviUiPlanStep>(
    raw,
    'steps',
    label,
    MAX_PARSE_PLAN_STEPS,
    readPlanStep,
  )
  return {
    id: optionalStringDefault(raw, 'id', label, 'plan-1', MAX_ID_CHARS),
    goal: optionalStringDefault(raw, 'goal', label, '', MAX_SUMMARY_CHARS),
    status: optionalStringDefault(raw, 'status', label, 'active', 64),
    steps,
    createdAt: optionalNonNegativeDefault(raw, 'createdAt', label, 0),
    updatedAt: optionalNonNegativeDefault(raw, 'updatedAt', label, 0),
  }
}

function readSkill(value: unknown, index: number): AnviUiSkill {
  const label = `workspace.skills[${index}]`
  const raw = record(value, label)
  return {
    path: requiredString(raw, 'path', label, MAX_PATH_CHARS),
    name: requiredString(raw, 'name', label, MAX_TITLE_CHARS),
    description: optionalStringDefault(raw, 'description', label, '', MAX_SUMMARY_CHARS),
  }
}

function readWorkspace(value: unknown): AnviUiWorkspace | null {
  if (value === undefined || value === null) return null
  const label = 'workspace'
  const raw = record(value, label)
  return {
    id: requiredString(raw, 'id', label, MAX_ID_CHARS),
    title: requiredString(raw, 'title', label, MAX_TITLE_CHARS),
    status: requiredString(raw, 'status', label, 64),
    memoryFile: optionalStringDefault(raw, 'memoryFile', label, '', MAX_PATH_CHARS),
    updatedAt: optionalNonNegativeDefault(raw, 'updatedAt', label, 0),
    plan: readPlan(raw.plan, `${label}.plan`),
    planProgress: readPlanProgress(raw.planProgress, `${label}.planProgress`),
    skills: boundedArray<AnviUiSkill>(raw, 'skills', label, MAX_PARSE_SKILLS, readSkill),
  }
}

function readBrowser(value: unknown): AnviUiBrowser | null {
  if (value === undefined || value === null) return null
  const label = 'browser'
  const raw = record(value, label)
  const sessionId = requiredString(raw, 'sessionId', label, MAX_ID_CHARS)
  if (!sessionId) throw invalid(`${label}.sessionId must not be empty`)
  return {
    sessionId,
    tabId: optionalString(raw, 'tabId', label, MAX_ID_CHARS),
    profile: optionalString(raw, 'profile', label, MAX_ID_CHARS),
    url: optionalStringDefault(raw, 'url', label, '', 2048),
    title: optionalStringDefault(raw, 'title', label, '', MAX_TITLE_CHARS),
    state: optionalStringDefault(raw, 'state', label, 'active', 64),
    activationStatus: optionalString(raw, 'activationStatus', label, 64),
    authState: optionalString(raw, 'authState', label, 64),
    updatedAt: optionalNonNegativeDefault(raw, 'updatedAt', label, 0),
  }
}

function readTask(value: unknown, index: number): AnviUiTask {
  const label = `tasks[${index}]`
  const raw = record(value, label)
  return {
    id: requiredString(raw, 'id', label, MAX_ID_CHARS),
    status: requiredString(raw, 'status', label, 64),
    title: requiredString(raw, 'title', label, MAX_TITLE_CHARS),
    detail: optionalStringDefault(raw, 'detail', label, '', MAX_SUMMARY_CHARS),
    agent: optionalString(raw, 'agent', label, MAX_ID_CHARS),
    updatedAt: optionalNonNegativeDefault(raw, 'updatedAt', label, 0),
  }
}

function readSubagentProgress(value: unknown, label: string): AnviUiSubagentProgress | null {
  if (value === undefined || value === null) return null
  const raw = record(value, label)
  let recentTools: string[] = []
  const recentRaw = raw.recentTools
  if (recentRaw !== undefined) {
    if (!Array.isArray(recentRaw)) throw invalid(`${label}.recentTools must be an array`)
    if (recentRaw.length > MAX_PARSE_SUBAGENT_RECENT_TOOLS) {
      throw invalid(`${label}.recentTools exceeds ${MAX_PARSE_SUBAGENT_RECENT_TOOLS} entries`)
    }
    recentTools = recentRaw.map((entry, at) => {
      if (typeof entry !== 'string') throw invalid(`${label}.recentTools[${at}] must be a string`)
      return boundedText(entry, `${label}.recentTools[${at}]`, 128)
    })
  }
  return {
    toolCount: optionalNullableNonNegative(raw, 'toolCount', label),
    turnCount: optionalNullableNonNegative(raw, 'turnCount', label),
    currentTool: optionalString(raw, 'currentTool', label, 128),
    activityState: optionalString(raw, 'activityState', label, 64),
    recentTools,
    observedAt: optionalNullableNonNegative(raw, 'observedAt', label),
  }
}

function readSubagent(value: unknown, index: number): AnviUiSubagent {
  const label = `subagents[${index}]`
  const raw = record(value, label)
  const agentId = requiredString(raw, 'agentId', label, MAX_ID_CHARS)
  if (!agentId) throw invalid(`${label}.agentId must not be empty`)
  return {
    agentId,
    role: requiredString(raw, 'role', label, 64),
    nativeRole: requiredString(raw, 'nativeRole', label, 64),
    goalSummary: optionalStringDefault(raw, 'goalSummary', label, '', MAX_SUMMARY_CHARS),
    state: requiredString(raw, 'state', label, 64),
    runId: optionalString(raw, 'runId', label, MAX_ID_CHARS),
    createdAt: optionalNonNegativeDefault(raw, 'createdAt', label, 0),
    updatedAt: optionalNonNegativeDefault(raw, 'updatedAt', label, 0),
    resultSummary: optionalString(raw, 'resultSummary', label, MAX_SUMMARY_CHARS),
    error: optionalString(raw, 'error', label, MAX_SUMMARY_CHARS),
    nativeState: optionalString(raw, 'nativeState', label, 64),
    model: optionalString(raw, 'model', label, MAX_ID_CHARS),
    progress: readSubagentProgress(raw.progress, `${label}.progress`),
    nativeObserved: optionalBooleanDefault(raw, 'nativeObserved', label, false),
  }
}

function readSupervisorAction(value: unknown, index: number): AnviUiSupervisorAction {
  const label = `supervisorActions[${index}]`
  const raw = record(value, label)
  return {
    seq: requiredNonNegative(raw, 'seq', label),
    kind: requiredString(raw, 'kind', label, 64),
    summary: optionalStringDefault(raw, 'summary', label, '', MAX_SUMMARY_CHARS),
  }
}

/**
 * Validate a host snapshot instead of trusting an unchecked object.
 *
 * `null`/`undefined` mean an older host without the bridge: safe empty
 * defaults. A present object is validated field by field; missing fields fall
 * back to defaults and malformed present fields throw.
 */
export function parseAnviUiSnapshot(value: unknown): AnviUiSnapshot {
  if (value === undefined || value === null) return emptyAnviUiSnapshot()
  const raw = record(value, 'snapshot')
  const workspace = readWorkspace(raw.workspace)
  return {
    generatedAt: optionalNonNegativeDefault(raw, 'generatedAt', 'snapshot', 0),
    initialized: optionalBooleanDefault(raw, 'initialized', 'snapshot', false),
    workspaceError: optionalString(raw, 'workspaceError', 'snapshot', 64),
    latestEventSeq: optionalNonNegativeDefault(raw, 'latestEventSeq', 'snapshot', 0),
    latestAuditSeq: optionalNonNegativeDefault(raw, 'latestAuditSeq', 'snapshot', 0),
    events: boundedArray<AnviUiEvent>(raw, 'events', 'snapshot', MAX_PARSE_EVENTS, readEvent),
    audit: boundedArray<AnviUiAuditEntry>(raw, 'audit', 'snapshot', MAX_PARSE_AUDIT, readAuditEntry),
    auditSkipped: optionalNonNegativeDefault(raw, 'auditSkipped', 'snapshot', 0),
    browser: readBrowser(raw.browser),
    tasks: boundedArray<AnviUiTask>(raw, 'tasks', 'snapshot', MAX_PARSE_TASKS, readTask),
    subagents: boundedArray<AnviUiSubagent>(
      raw,
      'subagents',
      'snapshot',
      MAX_PARSE_SUBAGENTS,
      readSubagent,
    ),
    subagentsAvailable: raw.subagents !== undefined,
    files: boundedArray<AnviUiFile>(raw, 'files', 'snapshot', MAX_PARSE_FILES, readFile),
    supervisorActions: boundedArray<AnviUiSupervisorAction>(
      raw,
      'supervisorActions',
      'snapshot',
      MAX_PARSE_ACTIONS,
      readSupervisorAction,
    ),
    truncated: optionalBooleanDefault(raw, 'truncated', 'snapshot', false),
    hasMore: optionalBooleanDefault(raw, 'hasMore', 'snapshot', false),
    workspace,
  }
}

export function hasAnviUiHost(): boolean {
  return isTauriHost()
}

function requestArgs(request?: AnviUiSnapshotRequest): Record<string, unknown> {
  const payload: Record<string, unknown> = {}
  if (request?.afterEventSeq !== undefined) {
    const cursor = request.afterEventSeq
    if (!Number.isInteger(cursor) || cursor < 0) {
      throw new Error('anvi ui snapshot: afterEventSeq must be a non-negative integer')
    }
    payload.afterEventSeq = cursor
  }
  if (request?.afterAuditSeq !== undefined) {
    const cursor = request.afterAuditSeq
    if (!Number.isInteger(cursor) || cursor < 0) {
      throw new Error('anvi ui snapshot: afterAuditSeq must be a non-negative integer')
    }
    payload.afterAuditSeq = cursor
  }
  return payload
}

/** Read one bounded Anvi UI snapshot from the trusted host command. */
export async function loadAnviUiSnapshot(
  request?: AnviUiSnapshotRequest,
): Promise<AnviUiSnapshot> {
  if (!isTauriHost()) throw new Error('anvi ui snapshot: desktop host is not available')
  const args = requestArgs(request)
  const raw =
    Object.keys(args).length > 0
      ? await invokeHost<unknown>('anvi_ui_snapshot', { request: args })
      : await invokeHost<unknown>('anvi_ui_snapshot', {})
  return parseAnviUiSnapshot(raw)
}

function commandInvalid(detail: string): Error {
  return new Error(`anvi ui command: ${detail}`)
}

function commandText(raw: Record<string, unknown>, key: string, max: number): string {
  const value = raw[key]
  if (typeof value !== 'string') throw commandInvalid(`${key} must be a string`)
  if (value.length > max) throw commandInvalid(`${key} exceeds ${max} characters`)
  return value
}

function commandNonNegative(raw: Record<string, unknown>, key: string): number {
  const value = raw[key]
  if (typeof value !== 'number' || !Number.isInteger(value) || value < 0) {
    throw commandInvalid(`${key} must be a non-negative integer`)
  }
  return value
}

function commandBoolean(raw: Record<string, unknown>, key: string): boolean {
  const value = raw[key]
  if (typeof value !== 'boolean') throw commandInvalid(`${key} must be a boolean`)
  return value
}

function parseCommandResult(action: AnviUiCommand['action'], value: unknown): AnviUiCommandResult {
  if (!value || typeof value !== 'object' || Array.isArray(value)) {
    throw commandInvalid('host returned no command result')
  }
  const raw = value as Record<string, unknown>
  if (raw.ok !== true) throw commandInvalid('command did not succeed')
  if (raw.action !== action) throw commandInvalid('host answered a different action')
  if (action === 'workspace.list') {
    const files = boundedArray<AnviUiFile>(
      raw,
      'files',
      'result',
      MAX_PARSE_FILES,
      readFile,
      [],
    )
    return {
      ok: true,
      action: 'workspace.list',
      files,
      truncated: optionalBooleanDefault(raw, 'truncated', 'result', false),
    }
  }
  if (action === 'workspace.read') {
    const path = commandText(raw, 'path', MAX_PATH_CHARS)
    const content = commandText(raw, 'content', MAX_READ_CONTENT_CHARS)
    return {
      ok: true,
      action: 'workspace.read',
      path,
      content,
      bytes: commandNonNegative(raw, 'bytes'),
      truncated: commandBoolean(raw, 'truncated'),
      limit: commandNonNegative(raw, 'limit'),
    }
  }
  if (action === 'workspace.write') {
    return {
      ok: true,
      action: 'workspace.write',
      path: commandText(raw, 'path', MAX_PATH_CHARS),
      bytes: commandNonNegative(raw, 'bytes'),
      eventSeq: commandNonNegative(raw, 'eventSeq'),
      auditId: commandText(raw, 'auditId', MAX_ID_CHARS),
    }
  }
  return {
    ok: true,
    action: 'plan.get',
    plan: readPlan(raw.plan, 'result.plan'),
    planProgress: readPlanProgress(raw.planProgress, 'result.planProgress'),
    truncated: optionalBooleanDefault(raw, 'truncated', 'result', false),
  }
}

function validateCommand(request: AnviUiCommand): void {
  if (!request || typeof request !== 'object' || Array.isArray(request)) {
    throw commandInvalid('request must be an object')
  }
  const keys = Object.keys(request as Record<string, unknown>)
  const allowed: Record<AnviUiCommand['action'], string[]> = {
    'workspace.list': ['action'],
    'workspace.read': ['action', 'path'],
    'workspace.write': ['action', 'path', 'content'],
    'plan.get': ['action'],
  }
  if (!(request.action in allowed)) throw commandInvalid('unsupported action')
  if (keys.some((key) => !allowed[request.action].includes(key))) {
    throw commandInvalid('unexpected field')
  }
  if (request.action === 'workspace.read' || request.action === 'workspace.write') {
    if (typeof request.path !== 'string' || !request.path) {
      throw commandInvalid('path must be a non-empty string')
    }
    if (request.path.length > MAX_PATH_CHARS) throw commandInvalid('path exceeds 200 characters')
  }
  if (request.action === 'workspace.write') {
    if (typeof request.content !== 'string') throw commandInvalid('content must be a string')
    if (request.content.length > MAX_WRITE_CONTENT_CHARS) {
      throw commandInvalid('content exceeds 32768 characters')
    }
  }
}

/** Send one whitelisted trusted-UI workspace action to the host. */
export async function sendAnviUiCommand(
  request: AnviUiCommand,
): Promise<AnviUiCommandResult> {
  validateCommand(request)
  if (!isTauriHost()) throw commandInvalid('desktop host is not available')
  const raw = await invokeHost<unknown>('anvi_ui_command', { request })
  return parseCommandResult(request.action, raw)
}

/** Subscribe to host invalidation events; resolves with the unlisten handle. */
export function subscribeAnviChanged(onChange: () => void): Promise<() => void> {
  return listenHost<unknown>(ANVI_CHANGED_EVENT, () => onChange())
}

/** Bound the message shown for a failed host command (static, no payloads). */
export function anviUiError(error: unknown): string {
  const message = error instanceof Error ? error.message : String(error)
  const clipped = message.length > MAX_MODEL_ERROR_CHARS
    ? `${message.slice(0, MAX_MODEL_ERROR_CHARS - 1)}…`
    : message
  return clipped
}
