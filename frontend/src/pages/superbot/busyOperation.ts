// Current Anvi busy operation → its quiet placeholder emoji.
//
// The live operation comes from the transient host busy event while it is
// active (see `liveBusyOperation.ts`); the snapshot `busyOperation` field is
// the fallback for refetch, older hosts and snapshot-only updates. The
// optional value is the live operation family reported by the main agent loop
// (direct tools and model calls, no legacy task rows needed) and wins when
// present. Older hosts omit it; then live tasks (queued/running/awaiting_approval)
// are ranked deterministically and the chosen task's kind and title/detail text
// pick one emoji category. No clock, randomness or process wording drives the
// emoji; the three dots behind it are static CSS spans animated in superbot.css
// and carry no process text.

import type { SuperbotSnapshot, SuperbotTask } from './client'

export const BUSY_OPERATIONS = [
  'thinking',
  'search',
  'browser',
  'subagent',
  'read',
  'write',
  'tool',
  'schedule',
  'memory',
  'channel',
  'approval',
  'meeting',
  'replying',
] as const

export type BusyOperation = (typeof BUSY_OPERATIONS)[number]

/** The single emoji each operation shows while a turn is busy. */
export const BUSY_OPERATION_EMOJI: Record<BusyOperation, string> = {
  thinking: '🤔',
  search: '🔍',
  browser: '🌐',
  subagent: '🤖',
  read: '📖',
  write: '✍️',
  tool: '🛠️',
  schedule: '⏰',
  memory: '🧠',
  channel: '✉️',
  approval: '⏳',
  meeting: '🎙️',
  replying: '💬',
}

export const ACTION_LIVE_STATUSES = ['queued', 'running', 'awaiting_approval']
export const BROWSER_LIVE_STATUSES = ['queued', 'running']

/** A task the host still counts as live for the current busy turn. */
export function isLiveTask(task: SuperbotTask): boolean {
  return task.kind === 'browser'
    ? BROWSER_LIVE_STATUSES.includes(task.status)
    : ACTION_LIVE_STATUSES.includes(task.status)
}

/**
 * Selection order across simultaneous live tasks: running browser work first,
 * then queued browser work, running/queued action work, running/queued subagent
 * work, and finally tasks merely awaiting user approval. Within one tier the
 * newest host task wins (`createdAt` when both carry one, otherwise later host
 * snapshot order; the host appends new tasks).
 */
function liveTaskRank(task: SuperbotTask): number {
  if (task.status === 'awaiting_approval') return 6
  if (task.kind === 'browser') return task.status === 'running' ? 0 : 1
  if (task.kind === 'action') return task.status === 'running' ? 2 : 3
  if (task.kind === 'subagent') return task.status === 'running' ? 4 : 5
  return 6
}

function isNewerTask(
  candidate: SuperbotTask,
  candidateIndex: number,
  current: SuperbotTask,
  currentIndex: number,
): boolean {
  const candidateAt = candidate.createdAt ?? 0
  const currentAt = current.createdAt ?? 0
  if (candidateAt > 0 && currentAt > 0 && candidateAt !== currentAt) {
    return candidateAt > currentAt
  }
  return candidateIndex > currentIndex
}

function selectedLiveTask(tasks: SuperbotTask[]): SuperbotTask | null {
  let chosen: SuperbotTask | null = null
  let chosenIndex = -1
  let chosenRank = Number.POSITIVE_INFINITY
  for (let index = 0; index < tasks.length; index += 1) {
    const task = tasks[index]
    if (!task || !isLiveTask(task)) continue
    const rank = liveTaskRank(task)
    const replace =
      chosen === null ||
      rank < chosenRank ||
      (rank === chosenRank && isNewerTask(task, index, chosen, chosenIndex))
    if (replace) {
      chosen = task
      chosenIndex = index
      chosenRank = rank
    }
  }
  return chosen
}

// Task kinds own their emoji first; a browser task's `browser-operator …
// snapshot` detail must stay browser work, not read work. Within an action
// task, earlier categories claim overlapping names (`create_schedule` stays
// schedule, `search_memory` stays memory, `list_channels` stays channels)
// before search/write/read and the generic tool fallback.
const OPERATION_KEYWORDS: ReadonlyArray<{ operation: BusyOperation; keywords: readonly string[] }> = [
  { operation: 'meeting', keywords: ['meeting', 'record', 'audio', '会议', '录音'] },
  { operation: 'schedule', keywords: ['schedule', 'cron', 'calendar', '预定', '定时', '提醒', '日程'] },
  { operation: 'memory', keywords: ['memory', 'remember', 'persona', '记忆', '人设'] },
  { operation: 'channel', keywords: ['send', 'message', 'channel', 'mail', '发送', '渠道', '邮件'] },
  { operation: 'approval', keywords: ['approve', 'approval', '审批', '确认'] },
  { operation: 'search', keywords: ['search', 'query', 'find', 'grep', 'lookup', '搜索', '查找', '查询', '检索'] },
  { operation: 'write', keywords: ['create', 'edit', 'write', 'update', 'save', '新建', '编辑', '保存', '写入'] },
  { operation: 'read', keywords: ['read', 'list', 'get', 'show', 'open', '查看', '读取', '列出'] },
]

function hasKeyword(text: string, keyword: string): boolean {
  if (/^[a-z0-9]+$/.test(keyword)) {
    // Treat underscores/hyphens like spaces so `search_sessions` matches
    // `search` while `target` does not match `get`, and allow the plural
    // action names (`list_channels`, `list_schedules`).
    return new RegExp(`(?:^|[^a-z0-9])${keyword}s?(?:$|[^a-z0-9])`).test(text)
  }
  return text.includes(keyword)
}

function classifyTask(task: SuperbotTask): BusyOperation {
  if (task.status === 'awaiting_approval') return 'approval'
  if (task.kind === 'browser') return 'browser'
  if (task.kind === 'subagent') return 'subagent'
  const text = `${task.title}\n${task.detail}`.toLowerCase()
  for (const { operation, keywords } of OPERATION_KEYWORDS) {
    if (keywords.some((keyword) => hasKeyword(text, keyword))) return operation
  }
  return 'tool'
}

function isBusyOperation(value: unknown): value is BusyOperation {
  return (
    typeof value === 'string' &&
    (BUSY_OPERATIONS as readonly string[]).includes(value)
  )
}

/**
 * The operation the busy placeholder reflects. A live event override wins
 * while a turn is busy; otherwise the host-reported snapshot `busyOperation`
 * wins (it tracks direct model/tool calls even when no legacy task row
 * exists); a missing or unknown value falls back to the deterministic legacy
 * task classification, then plain thinking.
 */
export function busyOperation(
  snapshot: Pick<SuperbotSnapshot, 'tasks' | 'busyOperation'>,
  override?: BusyOperation | null,
): BusyOperation {
  if (override && isBusyOperation(override)) return override
  if (isBusyOperation(snapshot.busyOperation)) return snapshot.busyOperation
  const task = selectedLiveTask(snapshot.tasks)
  return task ? classifyTask(task) : 'thinking'
}

/** The single placeholder emoji for the current host busy operation. */
export function busyOperationEmoji(
  snapshot: Pick<SuperbotSnapshot, 'tasks' | 'busyOperation'>,
  override?: BusyOperation | null,
): string {
  return BUSY_OPERATION_EMOJI[busyOperation(snapshot, override)]
}
