// The runtime compacting its own context, mid-turn.
//
// Anvil's own `/compact` writes a message and has its own row. What this file
// covers is the other path: pi deciding on its own that the context is near its
// window (`threshold`) or that the provider refused the request as too large
// (`overflow`). Those used to arrive as `unknown` events with their reason
// dropped, so the transcript showed an unexplained gap — or, when the turn then
// had no answer, nothing at all.

import { describe, expect, it } from 'vitest'
import type { SessionEvent } from '../client'
import { buildTurnParts } from '../useChatSession'

const RUN = 'pi-1:r1'

function event(
  seq: number,
  kind: SessionEvent['kind'],
  payload: Record<string, unknown> = {},
): SessionEvent {
  return { sessionId: 'pi-1', runId: RUN, seq, kind, at: '2026-12-10T00:00:00Z', payload }
}

describe('the runtime compacting on its own', () => {
  it('draws a row with the reason and keeps the order of the turn', () => {
    const parts = buildTurnParts(
      [
        event(1, 'turn_started', { prompt: 'draw it' }),
        event(2, 'thinking', { delta: '先看文档' }),
        event(3, 'compacted', { phase: 'start', reason: 'threshold' }),
        event(4, 'compacted', {
          phase: 'end',
          reason: 'threshold',
          aborted: false,
          willRetry: false,
          tokensBefore: 120_000,
          tokensAfter: 40_000,
        }),
        event(5, 'text_delta', { delta: '画好了' }),
      ],
      RUN,
    )

    expect(parts.map((part) => part.kind)).toEqual(['thinking', 'compaction', 'text'])
    expect(parts[1]).toMatchObject({
      kind: 'compaction',
      state: 'done',
      reason: 'threshold',
      tokensBefore: 120_000,
      tokensAfter: 40_000,
    })
  })

  it('marks a failed overflow compaction instead of hiding it', () => {
    const parts = buildTurnParts(
      [
        event(1, 'compacted', { phase: 'start', reason: 'overflow' }),
        event(2, 'compacted', {
          phase: 'end',
          reason: 'overflow',
          aborted: false,
          willRetry: false,
          error: 'Context overflow recovery failed: 400 too large',
        }),
      ],
      RUN,
    )
    expect(parts).toHaveLength(1)
    expect(parts[0]).toMatchObject({
      kind: 'compaction',
      state: 'failed',
      reason: 'overflow',
      error: expect.stringContaining('too large'),
    })
  })

  it('creates a row for an end that arrived without its start', () => {
    // A page that joined mid-compaction: still worth a line.
    const parts = buildTurnParts(
      [event(1, 'compacted', { phase: 'end', reason: 'threshold', tokensBefore: 90_000 })],
      RUN,
    )
    expect(parts[0]).toMatchObject({ kind: 'compaction', state: 'done' })
  })

  it('ignores the manual compaction, which has its own row', () => {
    const parts = buildTurnParts(
      [
        event(1, 'compacted', { phase: 'start', reason: 'manual' }),
        event(2, 'compacted', { phase: 'end', reason: 'manual' }),
        // The host's own record of a manual compaction carries no phase.
        event(3, 'compacted', { compaction: 'done', collapsed: 4, kept: 6 }),
      ],
      RUN,
    )
    expect(parts).toEqual([])
  })
})
