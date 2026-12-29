import { afterEach, describe, expect, it, vi } from 'vitest'
import {
  BUSY_OPERATIONS,
  BUSY_OPERATION_EMOJI,
  busyOperation,
  busyOperationEmoji,
  type BusyOperation,
} from '../busyOperation'
import {
  parseSuperbotBusyEvent,
  subscribeSuperbotBusy,
  SUPERBOT_BUSY_EVENT,
} from '../client'
import {
  BUSY_OPERATION_MIN_DWELL_MS,
  INITIAL_LIVE_BUSY_STATE,
  applyLiveBusyDwellElapsed,
  applyLiveBusyOperation,
  applyLiveBusySnapshot,
  liveBusyDwellDelay,
  liveBusyOverride,
  type LiveBusyState,
} from '../liveBusyOperation'

afterEach(() => {
  delete (window as unknown as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__
})

describe('busy operation vocabulary', () => {
  it('maps all 13 operations to one unique emoji each, including live replying', () => {
    expect(BUSY_OPERATIONS).toHaveLength(13)
    expect(BUSY_OPERATIONS).toContain('replying')
    expect(BUSY_OPERATION_EMOJI.replying).toBe('💬')
    const emojis = Object.values(BUSY_OPERATION_EMOJI)
    expect(new Set(emojis).size).toBe(BUSY_OPERATIONS.length)
    for (const operation of BUSY_OPERATIONS) {
      expect(BUSY_OPERATION_EMOJI[operation], operation).toBeTruthy()
      expect(busyOperation({ tasks: [], busyOperation: operation })).toBe(operation)
      expect(busyOperationEmoji({ tasks: [], busyOperation: operation })).toBe(
        BUSY_OPERATION_EMOJI[operation],
      )
    }
  })

  it('lets a live event override win over the snapshot value and legacy tasks', () => {
    expect(busyOperation({ tasks: [], busyOperation: 'thinking' }, 'browser')).toBe('browser')
    expect(busyOperationEmoji({ tasks: [], busyOperation: 'thinking' }, 'replying')).toBe('💬')
    // Without an override the snapshot field and task fallback behave as before.
    expect(busyOperation({ tasks: [], busyOperation: 'search' }, null)).toBe('search')
    expect(busyOperation({ tasks: [] }, 'tool')).toBe('tool')
    expect(busyOperation({ tasks: [] })).toBe('thinking')
  })
})

describe('transient busy event parsing', () => {
  it('accepts every fixed operation and null while dropping extra fields', () => {
    expect(SUPERBOT_BUSY_EVENT).toBe('anvil://superbot-busy')
    expect(parseSuperbotBusyEvent({ operation: null })).toEqual({ operation: null })
    expect(parseSuperbotBusyEvent({ operation: null, extra: 'dropped' })).toEqual({
      operation: null,
    })
    for (const operation of BUSY_OPERATIONS) {
      const parsed = parseSuperbotBusyEvent({ operation, url: 'https://secret.test', text: 'x' })
      expect(parsed, operation).toEqual({ operation })
      expect(Object.keys(parsed ?? {})).toEqual(['operation'])
    }
  })

  it('rejects malformed payloads so the UI ignores them', () => {
    const invalid: unknown[] = [
      null,
      undefined,
      'browser',
      [],
      7,
      true,
      {},
      { operation: undefined },
      { operation: 7 },
      { operation: 'dancing' },
      { operation: 'browser.open' },
      { operation: ['browser'] },
      { operation: { name: 'browser' } },
      { name: 'browser' },
    ]
    for (const value of invalid) {
      expect(parseSuperbotBusyEvent(value), JSON.stringify(value)).toBeNull()
    }
  })

  it('subscribes as a resolved no-op outside Tauri', async () => {
    const handler = vi.fn()
    const unsubscribe = await subscribeSuperbotBusy(handler)
    expect(typeof unsubscribe).toBe('function')
    expect(() => unsubscribe()).not.toThrow()
    expect(handler).not.toHaveBeenCalled()
  })
})

describe('live busy dwell state machine', () => {
  function display(start: BusyOperation, startAt: number): LiveBusyState {
    return applyLiveBusyOperation(INITIAL_LIVE_BUSY_STATE, start, startAt)
  }

  it('switches immediately on the first event and holds each operation for the minimum dwell', () => {
    expect(BUSY_OPERATION_MIN_DWELL_MS).toBe(450)
    let state = display('browser', 1_000)
    expect(state.displayed).toBe('browser')
    expect(liveBusyOverride(state)).toBe('browser')
    expect(liveBusyDwellDelay(state, 1_000)).toBeNull()

    // Fast search then a newer write: only the latest pending op applies.
    state = applyLiveBusyOperation(state, 'search', 1_100)
    expect(liveBusyOverride(state)).toBe('browser')
    expect(liveBusyDwellDelay(state, 1_100)).toBe(350)
    state = applyLiveBusyOperation(state, 'write', 1_150)
    const pendingState = state
    expect(state.pending).toBe('write')
    expect(liveBusyDwellDelay(state, 1_150)).toBe(300)
    // A repeated pending op does not change the dwell anchor.
    state = applyLiveBusyOperation(state, 'write', 1_300)
    expect(state).toBe(pendingState)
    expect(liveBusyDwellDelay(state, 1_300)).toBe(150)
    expect(liveBusyDwellDelay(state, 1_449)).toBe(1)

    state = applyLiveBusyDwellElapsed(state, 'thinking', 1_450)
    expect(state.displayed).toBe('write')
    expect(state.pending).toBeNull()
    expect(state.displayedAt).toBe(1_450)
    expect(liveBusyOverride(state)).toBe('write')
  })

  it('applies a distinct operation immediately once the minimum dwell elapsed', () => {
    const state = display('browser', 1_000)
    const next = applyLiveBusyOperation(state, 'replying', 1_450)
    expect(next.displayed).toBe('replying')
    expect(next.pending).toBeNull()
    expect(next.displayedAt).toBe(1_450)
    // A repeated same-value event leaves the state untouched.
    expect(applyLiveBusyOperation(next, 'replying', 1_900)).toBe(next)
    // Returning to the displayed operation cancels a pending dwell target.
    const pending = applyLiveBusyOperation(next, 'browser', 1_500)
    expect(pending.pending).toBe('browser')
    expect(applyLiveBusyOperation(pending, 'replying', 1_550).pending).toBeNull()
  })

  it('lets a caught-up snapshot take over and clears when the snapshot moves on', () => {
    const state = display('browser', 1_000)
    // Snapshot still says thinking (stale/lagging): the live op keeps its dwell.
    expect(applyLiveBusySnapshot(state, 'thinking', 1_100)).toBe(state)
    // Snapshot catches up: the snapshot may drive the same value.
    const mirrored = applyLiveBusySnapshot(state, 'browser', 1_120)
    expect(mirrored.mirrored).toBe(true)
    expect(liveBusyOverride(mirrored)).toBeNull()
    // Snapshot moved on without an event: the override is cleared for good.
    const moved = applyLiveBusySnapshot(mirrored, 'search', 1_200)
    expect(moved).toBe(INITIAL_LIVE_BUSY_STATE)
    expect(liveBusyOverride(moved)).toBeNull()
    // A pending dwell is never cancelled by a snapshot; it applies at the end.
    const pending = applyLiveBusyOperation(mirrored, 'replying', 1_200)
    expect(applyLiveBusySnapshot(pending, 'replying', 1_250)).toBe(pending)
    expect(liveBusyOverride(pending)).toBe('browser')
    const applied = applyLiveBusyDwellElapsed(pending, 'replying', 1_450)
    expect(applied.displayed).toBe('replying')
    expect(applied.mirrored).toBe(true)
    expect(liveBusyOverride(applied)).toBeNull()
  })

  it('clears the override when the dwell already ended and no snapshot matched', () => {
    const state = display('browser', 1_000)
    expect(applyLiveBusySnapshot(state, 'browser', 1_050).mirrored).toBe(true)
    const stale = display('browser', 1_000)
    // Snapshot differs after the dwell elapsed with no catch-up: snapshot wins.
    expect(applyLiveBusySnapshot(stale, 'search', 1_500)).toBe(INITIAL_LIVE_BUSY_STATE)
  })
})
