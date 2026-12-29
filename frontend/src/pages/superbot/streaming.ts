// Transient streaming protocol for Anvi live replies.
//
// The host emits `anvil://superbot-stream` events carrying only safe
// user-visible reply text extracted from Pi's streamed JSON envelope. The
// payload is cumulative (`text`) plus the newest incremental `delta`, and a
// `done` lifecycle event clears the matching draft. Raw JSON, DSML, tool_calls,
// operations, reasoning or internal fields never travel here.

export const SUPERBOT_STREAM_EVENT = 'anvil://superbot-stream'

export const MAX_STREAM_ID_CHARS = 128
export const MAX_STREAM_TEXT_CHARS = 20_000
export const MAX_STREAM_DELTA_CHARS = 16_000

/** One parsed, sanitized host stream event. */
export interface SuperbotStreamEvent {
  streamId: string
  turnId?: string
  messageId?: string
  text: string
  delta?: string
  done: boolean
}

/** Live assistant draft rendered in place of a still-streaming reply. */
export interface StreamingReply {
  streamId: string
  turnId?: string
  messageId?: string
  text: string
}

export interface StreamingUpdate {
  next: StreamingReply | null
  /** Stream id that must be treated as retired after this event. */
  retire: string | null
}

/** All C0 controls plus DEL are rejected in identifiers. */
const ID_CONTROL_CHARS = /[\u0000-\u001F\u007F]/
/** Reply text keeps newlines/tabs/CR but rejects other control characters. */
const TEXT_CONTROL_CHARS = /[\u0000-\u0008\u000B\u000C\u000E-\u001F\u007F]/

function charCount(value: string): number {
  let count = 0
  for (const _char of value) count += 1
  return count
}

function readId(value: unknown): string | null {
  if (typeof value !== 'string') return null
  const trimmed = value.trim()
  if (!trimmed || trimmed !== value) return null
  if (trimmed.length > MAX_STREAM_ID_CHARS) return null
  if (ID_CONTROL_CHARS.test(trimmed)) return null
  return trimmed
}

function readOptionalId(raw: Record<string, unknown>, key: string): string | undefined | null {
  const value = raw[key]
  if (value === undefined || value === null) return undefined
  return readId(value)
}

/**
 * Strictly validate one host stream payload. Invalid/malformed events return
 * `null` so the UI can ignore them without crashing; unknown extra fields are
 * dropped and never stored.
 */
export function parseSuperbotStreamEvent(value: unknown): SuperbotStreamEvent | null {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return null
  const raw = value as Record<string, unknown>
  const streamId = readId(raw.streamId)
  if (streamId === null) return null
  const turnId = readOptionalId(raw, 'turnId')
  if (turnId === null) return null
  const messageId = readOptionalId(raw, 'messageId')
  if (messageId === null) return null
  if (typeof raw.text !== 'string') return null
  if (charCount(raw.text) > MAX_STREAM_TEXT_CHARS) return null
  if (TEXT_CONTROL_CHARS.test(raw.text)) return null
  if (typeof raw.done !== 'boolean') return null
  let delta: string | undefined
  if (raw.delta !== undefined && raw.delta !== null) {
    if (typeof raw.delta !== 'string') return null
    if (charCount(raw.delta) > MAX_STREAM_DELTA_CHARS) return null
    if (TEXT_CONTROL_CHARS.test(raw.delta)) return null
    delta = raw.delta
  }
  const event: SuperbotStreamEvent = { streamId, text: raw.text, done: raw.done }
  if (turnId !== undefined) event.turnId = turnId
  if (messageId !== undefined) event.messageId = messageId
  if (delta !== undefined) event.delta = delta
  return event
}

/**
 * Reduce one validated stream event into the current transient draft. The host
 * sends cumulative text keyed by a unique `streamId`, so a newer stream id
 * replaces the old draft and `done` clears only its matching draft.
 */
export function reduceStreamingReply(
  current: StreamingReply | null,
  event: SuperbotStreamEvent,
): StreamingUpdate {
  if (event.done) {
    return {
      next: current && current.streamId === event.streamId ? null : current,
      retire: event.streamId,
    }
  }
  if (!event.text) {
    return { next: current, retire: null }
  }
  if (current && current.streamId === event.streamId) {
    if (current.text === event.text) return { next: current, retire: null }
    const next: StreamingReply = { ...current, text: event.text }
    if (event.turnId !== undefined) next.turnId = event.turnId
    if (event.messageId !== undefined) next.messageId = event.messageId
    return { next, retire: null }
  }
  const next: StreamingReply = { streamId: event.streamId, text: event.text }
  if (event.turnId !== undefined) next.turnId = event.turnId
  if (event.messageId !== undefined) next.messageId = event.messageId
  return { next, retire: current ? current.streamId : null }
}
