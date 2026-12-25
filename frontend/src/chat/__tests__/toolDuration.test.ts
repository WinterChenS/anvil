import { describe, expect, it } from 'vitest'
import type { SessionEvent } from '../client'
import { buildTurnParts } from '../useChatSession'
import { formatToolDuration } from '../../pages/chat/turnActivity'

function event(
  seq: number,
  kind: SessionEvent['kind'],
  payload: Record<string, unknown>,
  at = '2026-11-20T00:00:00.000Z',
): SessionEvent {
  return { sessionId: 's', runId: 'r', seq, kind, at, payload }
}

describe('formatToolDuration', () => {
  it('formats sub-second calls in whole milliseconds', () => {
    expect(formatToolDuration(487)).toBe('487ms')
    expect(formatToolDuration(20)).toBe('20ms')
    expect(formatToolDuration(0)).toBe('0ms')
  })

  it('formats longer calls in seconds and minutes', () => {
    expect(formatToolDuration(1400)).toBe('1.4s')
    expect(formatToolDuration(62_000)).toBe('1m 2s')
  })

  it('returns an empty string when nothing was measured', () => {
    expect(formatToolDuration(null)).toBe('')
    expect(formatToolDuration(undefined)).toBe('')
    expect(formatToolDuration(Number.NaN)).toBe('')
  })
})

describe('tool duration from the event ledger', () => {
  it('measures a successful call from its call and result timestamps', () => {
    const parts = buildTurnParts([
      event(1, 'tool_call', { tool: 'read', args: 'a.md' }, '2026-11-20T00:00:00.000Z'),
      event(2, 'tool_result', { tool: 'read', ok: true, output: 'a' }, '2026-11-20T00:00:00.487Z'),
    ])
    const tool = parts[0]
    expect(tool.kind).toBe('tool')
    expect(tool.kind === 'tool' && tool.tool.durationMs).toBe(487)
  })

  it('measures a failed call and keeps the pairing when events arrive out of order', () => {
    const parts = buildTurnParts([
      event(4, 'tool_result', { tool: 'bash', ok: false, output: 'boom' }, '2026-11-20T00:00:00.020Z'),
      event(3, 'tool_call', { tool: 'bash', args: 'false' }, '2026-11-20T00:00:00.000Z'),
    ])
    const tool = parts[0]
    expect(tool.kind).toBe('tool')
    expect(tool.kind === 'tool' && tool.tool.ok).toBe(false)
    expect(tool.kind === 'tool' && tool.tool.durationMs).toBe(20)
  })

  it('does not invent a duration when a timestamp is invalid', () => {
    const parts = buildTurnParts([
      event(1, 'tool_call', { tool: 'read', args: 'a.md' }, 'not-a-date'),
      event(2, 'tool_result', { tool: 'read', ok: true, output: 'a' }, '2026-11-20T00:00:00.487Z'),
    ])
    const tool = parts[0]
    expect(tool.kind).toBe('tool')
    expect(tool.kind === 'tool' && tool.tool.durationMs).toBeNull()
  })

  it('leaves an unresolved call without a duration', () => {
    const parts = buildTurnParts([event(1, 'tool_call', { tool: 'bash', args: 'sleep 9' })])
    const tool = parts[0]
    expect(tool.kind).toBe('tool')
    expect(tool.kind === 'tool' && tool.tool.durationMs).toBeNull()
  })
})
