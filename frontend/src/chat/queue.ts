// Queued turns belong to a conversation, not to the chat page or one mounted
// view. Switching conversations, opening another route or closing the page must
// not drop what the reader already wrote; the provider drains each queue when
// that conversation is idle again.

import type { ContextRef, PermissionMode, ThinkingLevel } from './client'

export interface QueuedTurn {
  id: string
  text: string
  refs: ContextRef[]
  /** The permissions/thinking chosen when it was queued; replay them on send. */
  permission?: PermissionMode
  thinking?: ThinkingLevel
  createdAt?: number
}

export type QueueMap = Record<string, QueuedTurn[]>

const QUEUE_STORE_KEY = 'anvil.chat.queues'

function isRef(value: unknown): value is ContextRef {
  if (!value || typeof value !== 'object') return false
  const ref = value as Partial<ContextRef>
  return (
    typeof ref.kind === 'string' &&
    typeof ref.path === 'string' &&
    (ref.kind === 'file' || ref.kind === 'dir' || ref.kind === 'skill')
  )
}

export function loadQueueMap(): QueueMap {
  try {
    const raw = window.localStorage.getItem(QUEUE_STORE_KEY)
    if (!raw) return {}
    const parsed = JSON.parse(raw) as unknown
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return {}
    const out: QueueMap = {}
    for (const [sessionId, value] of Object.entries(parsed as Record<string, unknown>)) {
      if (!Array.isArray(value) || sessionId === '') continue
      const items: QueuedTurn[] = []
      for (const entry of value) {
        if (!entry || typeof entry !== 'object') continue
        const item = entry as Partial<QueuedTurn>
        if (typeof item.id !== 'string' || typeof item.text !== 'string' || item.text.trim() === '') continue
        items.push({
          id: item.id,
          text: item.text,
          refs: Array.isArray(item.refs) ? item.refs.filter(isRef) : [],
          permission:
            item.permission === 'readonly' ||
            item.permission === 'medium' ||
            item.permission === 'high' ||
            item.permission === 'full'
              ? item.permission
              : undefined,
          thinking: typeof item.thinking === 'string' ? (item.thinking as ThinkingLevel) : undefined,
          createdAt: typeof item.createdAt === 'number' ? item.createdAt : undefined,
        })
      }
      if (items.length > 0) out[sessionId] = items
    }
    return out
  } catch {
    return {}
  }
}

export function saveQueueMap(map: QueueMap): void {
  try {
    window.localStorage.setItem(QUEUE_STORE_KEY, JSON.stringify(map))
  } catch {
    // Best effort: disabled storage must not break the conversation.
  }
}

export const EMPTY_QUEUE: QueuedTurn[] = []
