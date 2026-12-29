// Client for the Anvi host commands.
//
// Only two IPC commands are involved: `superbot_snapshot` reads the current
// state, and `superbot_command` applies one command and returns the latest
// snapshot. `anvil://superbot-changed` is an invalidation signal only — its
// payload is ignored and a fresh snapshot is read instead.

import { invokeHost, listenHost, isTauriHost } from '../../host/tauri'
import { BUSY_OPERATIONS, type BusyOperation } from './busyOperation'
import {
  SUPERBOT_STREAM_EVENT,
  parseSuperbotStreamEvent,
  type SuperbotStreamEvent,
} from './streaming'

export const SUPERBOT_CHANGED_EVENT = 'anvil://superbot-changed'
export const SUPERBOT_BUSY_EVENT = 'anvil://superbot-busy'
export { SUPERBOT_STREAM_EVENT, parseSuperbotStreamEvent }
export type { SuperbotStreamEvent }

/** One parsed, value-only transient busy event from the host. */
export interface SuperbotBusyEvent {
  operation: BusyOperation | null
}

export type SuperbotMessageRole = 'user' | 'assistant' | 'followup' | 'system'
export type SuperbotTaskKind = 'browser' | 'action' | 'subagent'

export type SuperbotAttachmentKind = 'file' | 'dir'

/** One attachment the composer sends with a turn; the host validates the path. */
export interface SuperbotInputAttachment {
  kind: SuperbotAttachmentKind
  path: string
  label?: string
  name?: string
}

/** One user attachment recorded on the host timeline. */
export interface SuperbotMessageAttachment {
  kind: SuperbotAttachmentKind
  name: string
  path: string
  label?: string
  bytes?: number
}

export interface SuperbotMessage {
  id: string
  role: SuperbotMessageRole
  text: string
  /** Unix milliseconds. */
  at: number
  /**
   * User attachments carried by the turn. Hosts before attachments omit the
   * field; the parser fills an empty list so legacy messages render no chips.
   */
  attachments?: SuperbotMessageAttachment[]
}

export interface SuperbotScheduleAttachment {
  kind: 'schedule'
  scheduleId: string
  name: string
  cron?: string
  nextRunAt?: string
  detail?: string
  recurrence?: string
}

export interface SuperbotFileAttachment {
  kind: 'html' | 'image' | 'file'
  name: string
  path: string
  relative?: string
  ext?: string
  typeLabel: string
  bytes?: number
}

export type SuperbotCredentialFieldType =
  | 'password'
  | 'account'
  | 'email'
  | 'username'
  | 'tel'
  | 'otp'
  | 'code'
  | 'text'

export interface SuperbotCredentialField {
  key: string
  type: SuperbotCredentialFieldType
  label: string
  placeholder?: string
  required: boolean
  secret: boolean
}

/** Host-derived login credential request attachment; never carries values. */
export interface SuperbotCredentialAttachment {
  kind: 'credential_request'
  requestId: string
  /** Canonical http/https origin the request was captured for. */
  site: string
  displaySite?: string
  title?: string
  actionLabel?: string
  fields: SuperbotCredentialField[]
  /** Unix milliseconds. */
  createdAt: number
  /** Unix milliseconds, or null while the request is still pending. */
  resolvedAt: number | null
  savedAt?: number
  savedFields?: string[]
}

export type SuperbotAttachment =
  | SuperbotScheduleAttachment
  | SuperbotFileAttachment
  | SuperbotCredentialAttachment

export interface SuperbotTask {
  id: string
  kind: SuperbotTaskKind
  title: string
  status: string
  detail: string
  plan?: string[]
  step?: number
  tabId?: string
  /** Native subagent run id bound by the host after dispatch starts. */
  runId?: string
  /** Delegated live session id; lets the host steer/stop a session-backed action. */
  sessionId?: string
  /** Host-derived attachment cards; unknown future kinds are ignored here. */
  attachments?: SuperbotAttachment[]
  /**
   * Assistant reply the task was requested from; `null` when the turn had no
   * reply. Absent on older hosts (the UI then falls back deterministically).
   */
  anchorMessageId?: string | null
  /** Host creation time in Unix ms; 0 on older saved tasks. */
  createdAt?: number
}

export interface SuperbotApproval {
  id: string
  title: string
  preview: string
  /** Unix milliseconds; the UI shows the host value and never assumes a TTL. */
  expiresAt: number
  /**
   * Assistant reply the approval card belongs to; `null` means a synthetic
   * card without a reply. Absent on older hosts (the UI then attaches it to
   * the latest assistant reply like the legacy layout).
   */
  anchorMessageId?: string | null
  /** Host creation time in Unix ms; absent on older hosts. */
  createdAt?: number
}

export type SuperbotApprovalDecision = 'approved' | 'rejected' | 'expired'

export interface SuperbotApprovalHistoryEntry {
  /** Approval id; the host de-duplication key. */
  id: string
  taskId: string
  /** Assistant reply the decision card was attached to, when known. */
  anchorMessageId: string | null
  title: string
  /** Host-redacted preview; never contains prepared payloads or tokens. */
  preview: string
  decision: SuperbotApprovalDecision
  /** Unix milliseconds. */
  decidedAt: number
}

export interface SuperbotPending {
  /** Host pending id; the `choose_pending` key and de-duplication key. */
  id: string
  title: string
  background: string
  options: string[]
  next: string
  /** Unix milliseconds. */
  at: number
  /** Assistant reply the choice card attaches to; null means a synthetic bubble. */
  anchorMessageId: string | null
}

export interface SuperbotPendingHistoryEntry {
  /** Pending id; the host de-duplication key. */
  id: string
  title: string
  background: string
  options: string[]
  next: string
  selectedIndex: number
  selectedText: string
  anchorMessageId: string | null
  /** Unix milliseconds. */
  at: number
}

export type SuperbotCompactionTrigger = 'auto' | 'manual'

/** Rolling host-side summary of compacted timeline messages. */
export interface SuperbotContextSummary {
  /** Host-bounded summary text; display-safe, never a prompt or completion. */
  text: string
  /** Id of the newest message covered by this summary, when known. */
  throughMessageId: string | null
  /** Cumulative number of messages folded into this summary. */
  coveredMessages: number
  /** Unix milliseconds. */
  updatedAt: number
  trigger: SuperbotCompactionTrigger
}

/** One completed host-side compaction, rendered as a timeline marker. */
export interface SuperbotCompaction {
  id: string
  /** Unix milliseconds. */
  at: number
  trigger: SuperbotCompactionTrigger
  throughMessageId: string | null
  /** Number of messages folded by this compaction. */
  coveredMessages: number
  beforeChars: number
  afterChars: number
}

/** Host context budget and status reported with every snapshot. */
export interface SuperbotContextState {
  summary: SuperbotContextSummary | null
  compactions: SuperbotCompaction[]
  totalMessages: number
  uncompactedMessages: number
  contextChars: number
  /** Host-side estimate only (chars / 2); never an exact token count. */
  estimatedTokens: number
  triggerChars: number
  keepRecentMessages: number
  /** Real catalog model window; `null` means unknown and is never invented. */
  windowTokens: number | null
  compacting: boolean
}

/** Safe defaults for hosts that predate context reporting. */
export function emptySuperbotContext(): SuperbotContextState {
  return {
    summary: null,
    compactions: [],
    totalMessages: 0,
    uncompactedMessages: 0,
    contextChars: 0,
    estimatedTokens: 0,
    triggerChars: 0,
    keepRecentMessages: 0,
    windowTokens: null,
    compacting: false,
  }
}

export type SuperbotGoalStatus = 'active' | 'paused' | 'completed' | 'cancelled'
export type SuperbotGoalStepStatus = 'pending' | 'active' | 'completed' | 'skipped'

export interface SuperbotGoalStep {
  text: string
  status: SuperbotGoalStepStatus
}

/** Host-computed progress for one goal; derived, never persisted by the host. */
export interface SuperbotGoalProgress {
  completed: number
  total: number
  /** Integer percentage (0-100) computed by the host. */
  percent: number
}

export interface SuperbotGoal {
  id: string
  title: string
  description: string
  status: SuperbotGoalStatus
  steps: SuperbotGoalStep[]
  /** Unix milliseconds. */
  createdAt: number
  /** Unix milliseconds. */
  updatedAt: number
  anchorMessageId: string | null
  progress: SuperbotGoalProgress
}

export interface SuperbotSnapshot {
  enabled: boolean
  proactive: boolean
  proactiveAutoReply: boolean
  idleMinutes: number
  busy: boolean
  /**
   * Live operation family reported by the host main agent loop while busy
   * (thinking/tool/search/browser...). Absent on older hosts and whenever no
   * main agent turn is active; the UI then falls back to legacy task hints.
   */
  busyOperation?: BusyOperation
  messages: SuperbotMessage[]
  tasks: SuperbotTask[]
  approvals: SuperbotApproval[]
  approvalHistory: SuperbotApprovalHistoryEntry[]
  pending: SuperbotPending[]
  pendingHistory: SuperbotPendingHistoryEntry[]
  goals: SuperbotGoal[]
  context: SuperbotContextState
  capabilities: unknown
}

export type SuperbotCommand =
  | { type: 'configure'; enabled?: boolean; proactive?: boolean; proactiveAutoReply?: boolean; idleMinutes?: number }
  | { type: 'send'; text: string; attachments?: SuperbotInputAttachment[] }
  | { type: 'steer'; taskId: string; text: string }
  | { type: 'stop'; taskId?: string }
  | { type: 'handoff'; taskId: string }
  | { type: 'decide'; id: string; approve: boolean }
  | { type: 'choose_pending'; id: string; optionIndex: number }
  | { type: 'activity' }
  | { type: 'goal_update'; id: string; title?: string; description?: string; status?: SuperbotGoalStatus; steps?: SuperbotGoalStep[] }
  | { type: 'goal_delete'; id: string }
  | { type: 'visible'; visible: boolean }

/** Trusted-UI login credential submission; values go only to the host command. */
export interface SuperbotCredentialSubmission {
  requestId: string
  site: string
  values: Record<string, string>
  save: boolean
}

/** Sanitized host response: saved field keys only, never field values. */
export interface SuperbotCredentialResult {
  ok: true
  requestId: string
  site: string
  savedFields: string[]
  savedAt: number
}

function invalid(detail: string): Error {
  return new Error(`superbot snapshot: ${detail}`)
}

function record(value: unknown, label: string): Record<string, unknown> {
  if (!value || typeof value !== 'object' || Array.isArray(value)) {
    throw invalid(`${label} must be an object`)
  }
  return value as Record<string, unknown>
}

function booleanField(raw: Record<string, unknown>, key: string): boolean {
  const value = raw[key]
  if (typeof value !== 'boolean') throw invalid(`${key} must be a boolean`)
  return value
}

function stringField(raw: Record<string, unknown>, key: string): string {
  const value = raw[key]
  if (typeof value !== 'string') throw invalid(`${key} must be a string`)
  return value
}

function numberField(raw: Record<string, unknown>, key: string): number {
  const value = raw[key]
  if (typeof value !== 'number' || !Number.isFinite(value)) {
    throw invalid(`${key} must be a finite number`)
  }
  return value
}

function readMessageAttachment(value: unknown, label: string): SuperbotMessageAttachment {
  const raw = record(value, label)
  const kind = stringField(raw, 'kind')
  if (kind !== 'file' && kind !== 'dir') throw invalid(`${label}.kind is not valid`)
  const attachment: SuperbotMessageAttachment = {
    kind,
    name: stringField(raw, 'name'),
    path: stringField(raw, 'path'),
  }
  if (raw.label !== undefined) attachment.label = stringField(raw, 'label')
  if (raw.bytes !== undefined) {
    const bytes = numberField(raw, 'bytes')
    if (bytes < 0 || !Number.isInteger(bytes)) {
      throw invalid(`${label}.bytes must be a non-negative integer`)
    }
    attachment.bytes = bytes
  }
  return attachment
}

function readMessage(value: unknown, index: number): SuperbotMessage {
  const raw = record(value, `messages[${index}]`)
  const role = stringField(raw, 'role')
  if (role !== 'user' && role !== 'assistant' && role !== 'followup' && role !== 'system') {
    throw invalid(`messages[${index}].role is not valid`)
  }
  const message: SuperbotMessage = {
    id: stringField(raw, 'id'),
    role,
    text: stringField(raw, 'text'),
    at: numberField(raw, 'at'),
  }
  // Older snapshots/messages never carried attachments; a present field is
  // validated strictly entry by entry.
  if (raw.attachments !== undefined) {
    if (!Array.isArray(raw.attachments)) {
      throw invalid(`messages[${index}].attachments must be an array`)
    }
    message.attachments = raw.attachments.map((entry, at) =>
      readMessageAttachment(entry, `messages[${index}].attachments[${at}]`),
    )
  } else {
    message.attachments = []
  }
  return message
}

function readTask(value: unknown, index: number): SuperbotTask {
  const raw = record(value, `tasks[${index}]`)
  const kind = stringField(raw, 'kind')
  if (kind !== 'browser' && kind !== 'action' && kind !== 'subagent') {
    throw invalid(`tasks[${index}].kind is not valid`)
  }
  const task: SuperbotTask = {
    id: stringField(raw, 'id'),
    kind,
    title: stringField(raw, 'title'),
    status: stringField(raw, 'status'),
    detail: stringField(raw, 'detail'),
  }
  if (raw.plan !== undefined) {
    if (!Array.isArray(raw.plan) || raw.plan.some((step) => typeof step !== 'string')) {
      throw invalid(`tasks[${index}].plan must be an array of strings`)
    }
    task.plan = [...(raw.plan as string[])]
  }
  if (raw.step !== undefined) {
    const step = raw.step
    if (typeof step !== 'number' || !Number.isFinite(step)) {
      throw invalid(`tasks[${index}].step must be a finite number`)
    }
    task.step = step
  }
  if (raw.tabId !== undefined) {
    if (typeof raw.tabId !== 'string') throw invalid(`tasks[${index}].tabId must be a string`)
    task.tabId = raw.tabId
  }
  if (raw.runId !== undefined) {
    if (typeof raw.runId !== 'string') throw invalid(`tasks[${index}].runId must be a string`)
    task.runId = raw.runId
  }
  if (raw.sessionId !== undefined) {
    if (typeof raw.sessionId !== 'string') {
      throw invalid(`tasks[${index}].sessionId must be a string`)
    }
    task.sessionId = raw.sessionId
  }
  if (raw.attachments !== undefined) {
    if (!Array.isArray(raw.attachments)) {
      throw invalid(`tasks[${index}].attachments must be an array`)
    }
    const attachments: SuperbotAttachment[] = []
    raw.attachments.forEach((entry, at) => {
      const parsed = readAttachment(entry, `tasks[${index}].attachments[${at}]`)
      if (parsed) attachments.push(parsed)
    })
    task.attachments = attachments
  }
  if (raw.anchorMessageId !== undefined) {
    task.anchorMessageId = anchorField(raw, `tasks[${index}]`)
  }
  if (raw.createdAt !== undefined) {
    const createdAt = numberField(raw, 'createdAt')
    if (!Number.isInteger(createdAt) || createdAt < 0) {
      throw invalid(`tasks[${index}].createdAt must be a non-negative integer`)
    }
    task.createdAt = createdAt
  }
  return task
}

function readAttachment(value: unknown, label: string): SuperbotAttachment | null {
  const raw = record(value, label)
  const kind = stringField(raw, 'kind')
  if (kind === 'schedule') {
    const attachment: SuperbotScheduleAttachment = {
      kind: 'schedule',
      scheduleId: stringField(raw, 'scheduleId'),
      name: stringField(raw, 'name'),
    }
    for (const key of ['cron', 'nextRunAt', 'detail', 'recurrence'] as const) {
      if (raw[key] !== undefined) attachment[key] = stringField(raw, key)
    }
    return attachment
  }
  if (kind === 'html' || kind === 'image' || kind === 'file') {
    const attachment: SuperbotFileAttachment = {
      kind,
      name: stringField(raw, 'name'),
      path: stringField(raw, 'path'),
      typeLabel: stringField(raw, 'typeLabel'),
    }
    if (raw.relative !== undefined) attachment.relative = stringField(raw, 'relative')
    if (raw.ext !== undefined) attachment.ext = stringField(raw, 'ext')
    if (raw.bytes !== undefined) {
      const bytes = numberField(raw, 'bytes')
      if (bytes < 0 || !Number.isInteger(bytes)) {
        throw invalid(`${label}.bytes must be a non-negative integer`)
      }
      attachment.bytes = bytes
    }
    return attachment
  }
  if (kind === 'credential_request') {
    const requestId = stringField(raw, 'requestId').trim()
    const site = stringField(raw, 'site').trim()
    if (!requestId) throw invalid(`${label}.requestId must not be empty`)
    if (!site) throw invalid(`${label}.site must not be empty`)
    if (!Array.isArray(raw.fields)) throw invalid(`${label}.fields must be an array`)
    if (raw.fields.length === 0 || raw.fields.length > 6) {
      throw invalid(`${label}.fields must contain 1 to 6 fields`)
    }
    const fields = raw.fields.map((entry, index) =>
      readCredentialField(entry, `${label}.fields[${index}]`),
    )
    const seenKeys = new Set<string>()
    for (const field of fields) {
      if (seenKeys.has(field.key)) throw invalid(`${label}.fields has duplicate key ${field.key}`)
      seenKeys.add(field.key)
    }
    const createdAt = numberField(raw, 'createdAt')
    let resolvedAt: number | null = null
    if (raw.resolvedAt !== undefined && raw.resolvedAt !== null) {
      resolvedAt = numberField(raw, 'resolvedAt')
    }
    const attachment: SuperbotCredentialAttachment = {
      kind: 'credential_request',
      requestId,
      site,
      fields,
      createdAt,
      resolvedAt,
    }
    for (const key of ['displaySite', 'title', 'actionLabel'] as const) {
      if (raw[key] !== undefined) attachment[key] = stringField(raw, key)
    }
    if (raw.savedAt !== undefined) attachment.savedAt = numberField(raw, 'savedAt')
    if (raw.savedFields !== undefined) {
      if (!Array.isArray(raw.savedFields) || raw.savedFields.some((key) => typeof key !== 'string')) {
        throw invalid(`${label}.savedFields must be an array of strings`)
      }
      attachment.savedFields = [...(raw.savedFields as string[])]
    }
    return attachment
  }
  // Forward-compatible: a future host kind is not a broken snapshot; this UI
  // simply does not render it yet.
  return null
}

const CREDENTIAL_FIELD_TYPES: SuperbotCredentialFieldType[] = [
  'password',
  'account',
  'email',
  'username',
  'tel',
  'otp',
  'code',
  'text',
]

function readCredentialField(value: unknown, label: string): SuperbotCredentialField {
  const raw = record(value, label)
  const key = stringField(raw, 'key').trim()
  if (!key) throw invalid(`${label}.key must not be empty`)
  const type = stringField(raw, 'type') as SuperbotCredentialFieldType
  if (!CREDENTIAL_FIELD_TYPES.includes(type)) throw invalid(`${label}.type is not valid`)
  const text = stringField(raw, 'label').trim()
  if (!text) throw invalid(`${label}.label must not be empty`)
  const required = booleanField(raw, 'required')
  const secret = booleanField(raw, 'secret')
  if (type === 'password' && !secret) throw invalid(`${label}.password must be secret`)
  const field: SuperbotCredentialField = { key, type, label: text, required, secret }
  if (raw.placeholder !== undefined) field.placeholder = stringField(raw, 'placeholder')
  return field
}

function readApproval(value: unknown, index: number): SuperbotApproval {
  const raw = record(value, `approvals[${index}]`)
  const approval: SuperbotApproval = {
    id: stringField(raw, 'id'),
    title: stringField(raw, 'title'),
    preview: stringField(raw, 'preview'),
    expiresAt: numberField(raw, 'expiresAt'),
  }
  if (raw.anchorMessageId !== undefined) {
    approval.anchorMessageId = anchorField(raw, `approvals[${index}]`)
  }
  if (raw.createdAt !== undefined) {
    const createdAt = numberField(raw, 'createdAt')
    if (!Number.isInteger(createdAt) || createdAt < 0) {
      throw invalid(`approvals[${index}].createdAt must be a non-negative integer`)
    }
    approval.createdAt = createdAt
  }
  return approval
}

function readApprovalHistory(value: unknown, index: number): SuperbotApprovalHistoryEntry {
  const raw = record(value, `approvalHistory[${index}]`)
  const decision = stringField(raw, 'decision')
  if (decision !== 'approved' && decision !== 'rejected' && decision !== 'expired') {
    throw invalid(`approvalHistory[${index}].decision is not valid`)
  }
  const anchor = raw.anchorMessageId
  if (anchor !== undefined && anchor !== null && typeof anchor !== 'string') {
    throw invalid(`approvalHistory[${index}].anchorMessageId must be a string or null`)
  }
  return {
    id: stringField(raw, 'id'),
    taskId: stringField(raw, 'taskId'),
    anchorMessageId: typeof anchor === 'string' ? anchor : null,
    title: stringField(raw, 'title'),
    preview: stringField(raw, 'preview'),
    decision,
    decidedAt: numberField(raw, 'decidedAt'),
  }
}

function stringArrayField(raw: Record<string, unknown>, key: string): string[] {
  const value = raw[key]
  if (!Array.isArray(value) || value.some((item) => typeof item !== 'string')) {
    throw invalid(`${key} must be an array of strings`)
  }
  return [...(value as string[])]
}

/**
 * Options are optional shortcuts in the generic card schema: a missing or
 * null list is tolerated as an empty list while a present list stays strict.
 */
function optionalStringArrayField(raw: Record<string, unknown>, key: string): string[] {
  if (raw[key] === undefined || raw[key] === null) return []
  return stringArrayField(raw, key)
}

function anchorField(raw: Record<string, unknown>, label: string): string | null {
  const anchor = raw.anchorMessageId
  if (anchor !== undefined && anchor !== null && typeof anchor !== 'string') {
    throw invalid(`${label}.anchorMessageId must be a string or null`)
  }
  return typeof anchor === 'string' ? anchor : null
}

function readPending(value: unknown, index: number): SuperbotPending {
  const raw = record(value, `pending[${index}]`)
  return {
    id: stringField(raw, 'id'),
    title: stringField(raw, 'title'),
    background: stringField(raw, 'background'),
    options: optionalStringArrayField(raw, 'options'),
    next: stringField(raw, 'next'),
    at: numberField(raw, 'at'),
    anchorMessageId: anchorField(raw, `pending[${index}]`),
  }
}

function nonNegativeIntegerField(
  raw: Record<string, unknown>,
  key: string,
  label: string,
): number {
  const value = raw[key]
  if (typeof value !== 'number' || !Number.isInteger(value) || value < 0) {
    throw invalid(`${label}.${key} must be a non-negative integer`)
  }
  return value
}

function compactionTriggerField(
  raw: Record<string, unknown>,
  label: string,
): SuperbotCompactionTrigger {
  const trigger = raw.trigger
  if (trigger !== 'auto' && trigger !== 'manual') {
    throw invalid(`${label}.trigger must be auto or manual`)
  }
  return trigger
}

function nullableStringField(raw: Record<string, unknown>, key: string, label: string): string | null {
  const value = raw[key]
  if (value === undefined || value === null) return null
  if (typeof value !== 'string') throw invalid(`${label}.${key} must be a string or null`)
  return value
}

function readContextSummary(value: unknown, label: string): SuperbotContextSummary {
  const raw = record(value, label)
  const trigger = compactionTriggerField(raw, label)
  return {
    text: stringField(raw, 'text'),
    throughMessageId: nullableStringField(raw, 'throughMessageId', label),
    coveredMessages: nonNegativeIntegerField(raw, 'coveredMessages', label),
    updatedAt: nonNegativeIntegerField(raw, 'updatedAt', label),
    trigger,
  }
}

function readCompaction(value: unknown, index: number): SuperbotCompaction {
  const label = `context.compactions[${index}]`
  const raw = record(value, label)
  const id = stringField(raw, 'id')
  if (!id.trim()) throw invalid(`${label}.id must not be empty`)
  return {
    id,
    at: nonNegativeIntegerField(raw, 'at', label),
    trigger: compactionTriggerField(raw, label),
    throughMessageId: nullableStringField(raw, 'throughMessageId', label),
    coveredMessages: nonNegativeIntegerField(raw, 'coveredMessages', label),
    beforeChars: nonNegativeIntegerField(raw, 'beforeChars', label),
    afterChars: nonNegativeIntegerField(raw, 'afterChars', label),
  }
}

function readContextState(value: unknown): SuperbotContextState {
  const raw = record(value, 'context')
  if (raw.summary === undefined) throw invalid('context.summary is missing')
  const summary = raw.summary === null ? null : readContextSummary(raw.summary, 'context.summary')
  const rawCompactions = raw.compactions
  if (rawCompactions !== undefined && !Array.isArray(rawCompactions)) {
    throw invalid('context.compactions must be an array')
  }
  // Older hosts may omit the marker list entirely; a present list stays strict.
  const compactions = Array.isArray(rawCompactions)
    ? rawCompactions.map((entry, index) => readCompaction(entry, index))
    : []
  let windowTokens: number | null = null
  if (raw.windowTokens !== undefined && raw.windowTokens !== null) {
    const window = raw.windowTokens
    if (typeof window !== 'number' || !Number.isInteger(window) || window <= 0) {
      throw invalid('context.windowTokens must be a positive integer or null')
    }
    windowTokens = window
  }
  return {
    summary,
    compactions,
    totalMessages: nonNegativeIntegerField(raw, 'totalMessages', 'context'),
    uncompactedMessages: nonNegativeIntegerField(raw, 'uncompactedMessages', 'context'),
    contextChars: nonNegativeIntegerField(raw, 'contextChars', 'context'),
    estimatedTokens: nonNegativeIntegerField(raw, 'estimatedTokens', 'context'),
    triggerChars: nonNegativeIntegerField(raw, 'triggerChars', 'context'),
    keepRecentMessages: nonNegativeIntegerField(raw, 'keepRecentMessages', 'context'),
    windowTokens,
    compacting: booleanField(raw, 'compacting'),
  }
}

const GOAL_STATUSES: SuperbotGoalStatus[] = ['active', 'paused', 'completed', 'cancelled']
const GOAL_STEP_STATUSES: SuperbotGoalStepStatus[] = ['pending', 'active', 'completed', 'skipped']

function readGoalStep(value: unknown, label: string): SuperbotGoalStep {
  const raw = record(value, label)
  const status = stringField(raw, 'status')
  if (!GOAL_STEP_STATUSES.includes(status as SuperbotGoalStepStatus)) {
    throw invalid(`${label}.status is not valid`)
  }
  return {
    text: stringField(raw, 'text'),
    status: status as SuperbotGoalStepStatus,
  }
}

function readGoal(value: unknown, index: number): SuperbotGoal {
  const label = `goals[${index}]`
  const raw = record(value, label)
  const id = stringField(raw, 'id')
  if (!id.trim()) throw invalid(`${label}.id must not be empty`)
  const status = stringField(raw, 'status')
  if (!GOAL_STATUSES.includes(status as SuperbotGoalStatus)) {
    throw invalid(`${label}.status is not valid`)
  }
  if (!Array.isArray(raw.steps)) throw invalid(`${label}.steps must be an array`)
  const steps = raw.steps.map((entry, at) => readGoalStep(entry, `${label}.steps[${at}]`))
  const progressLabel = `${label}.progress`
  const progressRaw = record(raw.progress, progressLabel)
  const completed = nonNegativeIntegerField(progressRaw, 'completed', progressLabel)
  const total = nonNegativeIntegerField(progressRaw, 'total', progressLabel)
  const percent = nonNegativeIntegerField(progressRaw, 'percent', progressLabel)
  if (percent > 100) throw invalid(`${progressLabel}.percent must be 0 to 100`)
  return {
    id,
    title: stringField(raw, 'title'),
    description: stringField(raw, 'description'),
    status: status as SuperbotGoalStatus,
    steps,
    createdAt: nonNegativeIntegerField(raw, 'createdAt', label),
    updatedAt: nonNegativeIntegerField(raw, 'updatedAt', label),
    anchorMessageId: anchorField(raw, label),
    progress: { completed, total, percent },
  }
}

function readPendingHistory(value: unknown, index: number): SuperbotPendingHistoryEntry {
  const raw = record(value, `pendingHistory[${index}]`)
  const selectedIndex = numberField(raw, 'selectedIndex')
  if (!Number.isInteger(selectedIndex) || selectedIndex < 0) {
    throw invalid(`pendingHistory[${index}].selectedIndex must be a non-negative integer`)
  }
  return {
    id: stringField(raw, 'id'),
    title: stringField(raw, 'title'),
    background: stringField(raw, 'background'),
    options: optionalStringArrayField(raw, 'options'),
    next: stringField(raw, 'next'),
    selectedIndex,
    selectedText: stringField(raw, 'selectedText'),
    anchorMessageId: anchorField(raw, `pendingHistory[${index}]`),
    at: numberField(raw, 'at'),
  }
}

function busyOperationField(raw: Record<string, unknown>): BusyOperation | undefined {
  const value = raw.busyOperation
  if (value === undefined || value === null) return undefined
  if (typeof value !== 'string' || !(BUSY_OPERATIONS as readonly string[]).includes(value)) {
    throw invalid(`busyOperation must be one of ${BUSY_OPERATIONS.join(', ')}`)
  }
  return value as BusyOperation
}

/** Validate a host snapshot instead of trusting an unchecked object. */
export function parseSuperbotSnapshot(value: unknown): SuperbotSnapshot {
  const raw = record(value, 'snapshot')
  const idleMinutes = numberField(raw, 'idleMinutes')
  if (!Number.isInteger(idleMinutes) || idleMinutes < 1 || idleMinutes > 1440) {
    throw invalid('idleMinutes must be an integer from 1 to 1440')
  }
  // Hosts before content-driven proactive replies omit the field; a present
  // field must be a boolean.
  const proactiveAutoReply =
    raw.proactiveAutoReply === undefined ? false : booleanField(raw, 'proactiveAutoReply')
  if (!Array.isArray(raw.messages)) throw invalid('messages must be an array')
  if (!Array.isArray(raw.tasks)) throw invalid('tasks must be an array')
  if (!Array.isArray(raw.approvals)) throw invalid('approvals must be an array')
  // Snapshots from hosts before approval history are tolerated as an empty
  // history; a present field must be a valid array.
  const rawHistory = raw.approvalHistory
  if (rawHistory !== undefined && !Array.isArray(rawHistory)) {
    throw invalid('approvalHistory must be an array')
  }
  // Older hosts predate pending choices; a present field must be valid.
  const rawPending = raw.pending
  if (rawPending !== undefined && !Array.isArray(rawPending)) {
    throw invalid('pending must be an array')
  }
  const rawPendingHistory = raw.pendingHistory
  if (rawPendingHistory !== undefined && !Array.isArray(rawPendingHistory)) {
    throw invalid('pendingHistory must be an array')
  }
  // Hosts before goals existed omit the field; a present list stays strict.
  const rawGoals = raw.goals
  if (rawGoals !== undefined && !Array.isArray(rawGoals)) {
    throw invalid('goals must be an array')
  }
  // Hosts before context reporting are tolerated with safe empty defaults; a
  // present context object is validated strictly field by field.
  const context = raw.context === undefined ? emptySuperbotContext() : readContextState(raw.context)
  // Hosts before the live busy operation omit the field; anything present
  // must name one of the known operation families.
  const busyOperation = busyOperationField(raw)
  if (raw.capabilities === undefined) throw invalid('capabilities is missing')
  const snapshot: SuperbotSnapshot = {
    enabled: booleanField(raw, 'enabled'),
    proactive: booleanField(raw, 'proactive'),
    proactiveAutoReply,
    idleMinutes,
    busy: booleanField(raw, 'busy'),
    messages: raw.messages.map(readMessage),
    tasks: raw.tasks.map(readTask),
    approvals: raw.approvals.map(readApproval),
    approvalHistory: Array.isArray(rawHistory)
      ? rawHistory.map(readApprovalHistory)
      : [],
    pending: Array.isArray(rawPending) ? rawPending.map(readPending) : [],
    pendingHistory: Array.isArray(rawPendingHistory)
      ? rawPendingHistory.map(readPendingHistory)
      : [],
    goals: Array.isArray(rawGoals) ? rawGoals.map((entry, index) => readGoal(entry, index)) : [],
    context,
    capabilities: raw.capabilities,
  }
  if (busyOperation !== undefined) snapshot.busyOperation = busyOperation
  return snapshot
}

export function hasSuperbotHost(): boolean {
  return isTauriHost()
}

export async function loadSuperbotSnapshot(): Promise<SuperbotSnapshot> {
  const raw = await invokeHost<unknown>('superbot_snapshot')
  return parseSuperbotSnapshot(raw)
}

export async function sendSuperbotCommand(command: SuperbotCommand): Promise<SuperbotSnapshot> {
  const raw = await invokeHost<unknown>('superbot_command', { request: command })
  return parseSuperbotSnapshot(raw)
}

function parseCredentialResult(value: unknown): SuperbotCredentialResult {
  const raw = record(value, 'credential result')
  if (!booleanField(raw, 'ok')) throw invalid('credential result did not succeed')
  const savedFields = stringArrayField(raw, 'savedFields')
  return {
    ok: true,
    requestId: stringField(raw, 'requestId'),
    site: stringField(raw, 'site'),
    savedFields,
    savedAt: numberField(raw, 'savedAt'),
  }
}

/**
 * Submit one login credential request through the trusted host command. The
 * host returns only saved field keys/timestamps; values are never echoed.
 */
export async function submitSuperbotCredential(
  submission: SuperbotCredentialSubmission,
): Promise<SuperbotCredentialResult> {
  const raw = await invokeHost<unknown>('superbot_submit_credential', { request: submission })
  return parseCredentialResult(raw)
}

export function subscribeSuperbotChanged(onChange: () => void): Promise<() => void> {
  return listenHost<unknown>(SUPERBOT_CHANGED_EVENT, () => onChange())
}

/**
 * Subscribe to transient main-agent reply deltas. The host sends only safe
 * user-visible reply text; malformed payloads are ignored. Outside Tauri this
 * is a safe no-op that resolves an unsubscribe stub.
 */
export function subscribeSuperbotStream(
  onEvent: (event: SuperbotStreamEvent) => void,
): Promise<() => void> {
  if (!isTauriHost()) return Promise.resolve(() => {})
  return listenHost<unknown>(SUPERBOT_STREAM_EVENT, (raw) => {
    const event = parseSuperbotStreamEvent(raw)
    if (event) onEvent(event)
  })
}

/**
 * Strictly validate one transient busy payload. Only `operation`, either
 * `null` or one of the fixed `BUSY_OPERATIONS`, is accepted; extra fields are
 * dropped and malformed payloads return `null` so the UI ignores them.
 */
export function parseSuperbotBusyEvent(value: unknown): SuperbotBusyEvent | null {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return null
  const raw = value as Record<string, unknown>
  if (!('operation' in raw)) return null
  const operation = raw.operation
  if (operation === null) return { operation: null }
  if (typeof operation !== 'string') return null
  if (!(BUSY_OPERATIONS as readonly string[]).includes(operation)) return null
  return { operation: operation as BusyOperation }
}

/**
 * Subscribe to transient busy-operation events so the live emoji switches
 * without waiting for a snapshot refetch. Malformed payloads are ignored.
 * Outside Tauri this is a safe no-op that resolves an unsubscribe stub.
 */
export function subscribeSuperbotBusy(
  onEvent: (event: SuperbotBusyEvent) => void,
): Promise<() => void> {
  if (!isTauriHost()) return Promise.resolve(() => {})
  return listenHost<unknown>(SUPERBOT_BUSY_EVENT, (raw) => {
    const event = parseSuperbotBusyEvent(raw)
    if (event) onEvent(event)
  })
}

export function describeSuperbotError(error: unknown): string {
  return error instanceof Error ? error.message : String(error)
}
