// Client for the Super Bot host commands.
//
// Only two IPC commands are involved: `superbot_snapshot` reads the current
// state, and `superbot_command` applies one command and returns the latest
// snapshot. `anvil://superbot-changed` is an invalidation signal only — its
// payload is ignored and a fresh snapshot is read instead.

import { invokeHost, listenHost, isTauriHost } from '../../host/tauri'

export const SUPERBOT_CHANGED_EVENT = 'anvil://superbot-changed'

export type SuperbotMessageRole = 'user' | 'assistant' | 'followup' | 'system'
export type SuperbotTaskKind = 'browser' | 'action'

export interface SuperbotMessage {
  id: string
  role: SuperbotMessageRole
  text: string
  /** Unix milliseconds. */
  at: number
}

export interface SuperbotTask {
  id: string
  kind: SuperbotTaskKind
  title: string
  status: string
  detail: string
  plan?: string[]
  step?: number
  tabId?: string
}

export interface SuperbotApproval {
  id: string
  title: string
  preview: string
  /** Unix milliseconds; the UI shows the host value and never assumes a TTL. */
  expiresAt: number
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

export interface SuperbotSnapshot {
  enabled: boolean
  proactive: boolean
  idleMinutes: number
  busy: boolean
  messages: SuperbotMessage[]
  tasks: SuperbotTask[]
  approvals: SuperbotApproval[]
  approvalHistory: SuperbotApprovalHistoryEntry[]
  capabilities: unknown
}

export type SuperbotCommand =
  | { type: 'configure'; enabled?: boolean; proactive?: boolean; idleMinutes?: number }
  | { type: 'send'; text: string }
  | { type: 'steer'; taskId: string; text: string }
  | { type: 'stop'; taskId?: string }
  | { type: 'handoff'; taskId: string }
  | { type: 'decide'; id: string; approve: boolean }
  | { type: 'activity' }
  | { type: 'visible'; visible: boolean }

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

function readMessage(value: unknown, index: number): SuperbotMessage {
  const raw = record(value, `messages[${index}]`)
  const role = stringField(raw, 'role')
  if (role !== 'user' && role !== 'assistant' && role !== 'followup' && role !== 'system') {
    throw invalid(`messages[${index}].role is not valid`)
  }
  return {
    id: stringField(raw, 'id'),
    role,
    text: stringField(raw, 'text'),
    at: numberField(raw, 'at'),
  }
}

function readTask(value: unknown, index: number): SuperbotTask {
  const raw = record(value, `tasks[${index}]`)
  const kind = stringField(raw, 'kind')
  if (kind !== 'browser' && kind !== 'action') {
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
  return task
}

function readApproval(value: unknown, index: number): SuperbotApproval {
  const raw = record(value, `approvals[${index}]`)
  return {
    id: stringField(raw, 'id'),
    title: stringField(raw, 'title'),
    preview: stringField(raw, 'preview'),
    expiresAt: numberField(raw, 'expiresAt'),
  }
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

/** Validate a host snapshot instead of trusting an unchecked object. */
export function parseSuperbotSnapshot(value: unknown): SuperbotSnapshot {
  const raw = record(value, 'snapshot')
  const idleMinutes = numberField(raw, 'idleMinutes')
  if (!Number.isInteger(idleMinutes) || idleMinutes < 1 || idleMinutes > 1440) {
    throw invalid('idleMinutes must be an integer from 1 to 1440')
  }
  if (!Array.isArray(raw.messages)) throw invalid('messages must be an array')
  if (!Array.isArray(raw.tasks)) throw invalid('tasks must be an array')
  if (!Array.isArray(raw.approvals)) throw invalid('approvals must be an array')
  // Snapshots from hosts before approval history are tolerated as an empty
  // history; a present field must be a valid array.
  const rawHistory = raw.approvalHistory
  if (rawHistory !== undefined && !Array.isArray(rawHistory)) {
    throw invalid('approvalHistory must be an array')
  }
  if (raw.capabilities === undefined) throw invalid('capabilities is missing')
  return {
    enabled: booleanField(raw, 'enabled'),
    proactive: booleanField(raw, 'proactive'),
    idleMinutes,
    busy: booleanField(raw, 'busy'),
    messages: raw.messages.map(readMessage),
    tasks: raw.tasks.map(readTask),
    approvals: raw.approvals.map(readApproval),
    approvalHistory: Array.isArray(rawHistory)
      ? rawHistory.map(readApprovalHistory)
      : [],
    capabilities: raw.capabilities,
  }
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

export function subscribeSuperbotChanged(onChange: () => void): Promise<() => void> {
  return listenHost<unknown>(SUPERBOT_CHANGED_EVENT, () => onChange())
}

export function describeSuperbotError(error: unknown): string {
  return error instanceof Error ? error.message : String(error)
}
