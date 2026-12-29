// Live busy-operation timing for the quiet Anvi processing pill.
//
// The host emits a transient `anvil://superbot-busy` event whenever the main
// agent's operation family changes. Fast tool phases can be far shorter than
// one snapshot refetch, so the visible emoji keeps each event-driven operation
// for at least `BUSY_OPERATION_MIN_DWELL_MS` before applying the latest pending
// one. Snapshot-only updates bypass the dwell: the override only exists while
// events are active and the snapshot drives whenever it caught up or moved on.

import { useCallback, useEffect, useRef, useState } from 'react'
import type { BusyOperation } from './busyOperation'
import { subscribeSuperbotBusy, type SuperbotBusyEvent } from './client'

/** Shortest time one event-driven operation stays on screen before switching. */
export const BUSY_OPERATION_MIN_DWELL_MS = 450

export interface LiveBusyState {
  /** Operation currently shown from live events, or null when none. */
  displayed: BusyOperation | null
  /** Newest distinct operation waiting for the minimum dwell to finish. */
  pending: BusyOperation | null
  /** Timestamp when the current displayed operation took over. */
  displayedAt: number
  /** The snapshot already reports `displayed`, so the snapshot can drive. */
  mirrored: boolean
}

export const INITIAL_LIVE_BUSY_STATE: LiveBusyState = {
  displayed: null,
  pending: null,
  displayedAt: 0,
  mirrored: false,
}

/**
 * Apply one non-null busy event. The first event switches immediately; a
 * distinct operation inside the dwell window becomes the latest pending one;
 * repeated same-value events never extend the dwell.
 */
export function applyLiveBusyOperation(
  state: LiveBusyState,
  operation: BusyOperation,
  now: number,
): LiveBusyState {
  if (state.displayed === null) {
    return { displayed: operation, pending: null, displayedAt: now, mirrored: false }
  }
  if (operation === state.displayed) {
    return state.pending === null ? state : { ...state, pending: null }
  }
  if (operation === state.pending) return state
  if (now - state.displayedAt >= BUSY_OPERATION_MIN_DWELL_MS) {
    return { displayed: operation, pending: null, displayedAt: now, mirrored: false }
  }
  return { ...state, pending: operation }
}

/** Apply the remembered pending operation once its minimum dwell has elapsed. */
export function applyLiveBusyDwellElapsed(
  state: LiveBusyState,
  snapshotOperation: BusyOperation | null,
  now: number,
): LiveBusyState {
  if (state.pending === null) return state
  return {
    displayed: state.pending,
    pending: null,
    displayedAt: now,
    mirrored: snapshotOperation === state.pending,
  }
}

/**
 * Reconcile the override with the snapshot: a caught-up snapshot takes over,
 * and a snapshot that moved on without an event clears the override so the
 * snapshot drives again. A pending dwell is never cancelled by a snapshot.
 */
export function applyLiveBusySnapshot(
  state: LiveBusyState,
  snapshotOperation: BusyOperation | null,
  now: number,
): LiveBusyState {
  if (snapshotOperation === null || state.displayed === null) return state
  if (state.pending !== null) return state
  if (snapshotOperation === state.displayed) {
    return state.mirrored ? state : { ...state, mirrored: true }
  }
  if (!state.mirrored && now - state.displayedAt < BUSY_OPERATION_MIN_DWELL_MS) {
    // A snapshot that raced ahead of the event (or lags behind it) must not
    // abandon the live operation's minimum dwell; the synced snapshot decides.
    return state
  }
  return INITIAL_LIVE_BUSY_STATE
}

/** Delay until the pending operation may replace `displayed`, or null. */
export function liveBusyDwellDelay(state: LiveBusyState, now: number): number | null {
  if (state.pending === null) return null
  return Math.max(0, state.displayedAt + BUSY_OPERATION_MIN_DWELL_MS - now)
}

/** The operation the live override still owns, or null when the snapshot drives. */
export function liveBusyOverride(state: LiveBusyState): BusyOperation | null {
  if (state.displayed === null) return null
  if (state.pending !== null) return state.displayed
  if (state.mirrored) return null
  return state.displayed
}

/**
 * Subscribe the mounted page to transient busy events and enforce the
 * event-driven minimum display time. `resetKey` identifies the live turn
 * (newest user message); any change or `null` drops the override and timer so
 * the next turn starts clean from the snapshot.
 */
export function useLiveBusyOperation(
  resetKey: string | null,
  snapshotOperation: BusyOperation | null,
): BusyOperation | null {
  const [state, setState] = useState<LiveBusyState>(INITIAL_LIVE_BUSY_STATE)
  const stateRef = useRef<LiveBusyState>(INITIAL_LIVE_BUSY_STATE)
  const timerRef = useRef<number | null>(null)
  const snapshotRef = useRef<BusyOperation | null>(snapshotOperation)
  snapshotRef.current = snapshotOperation

  const commit = useCallback((next: LiveBusyState) => {
    stateRef.current = next
    setState(next)
  }, [])

  const clearTimer = useCallback(() => {
    if (timerRef.current !== null) {
      window.clearTimeout(timerRef.current)
      timerRef.current = null
    }
  }, [])

  const syncTimer = useCallback(
    (current: LiveBusyState, now: number) => {
      clearTimer()
      const delay = liveBusyDwellDelay(current, now)
      if (delay === null) return
      timerRef.current = window.setTimeout(() => {
        timerRef.current = null
        const applied = applyLiveBusyDwellElapsed(
          stateRef.current,
          snapshotRef.current,
          Date.now(),
        )
        stateRef.current = applied
        setState(applied)
      }, delay)
    },
    [clearTimer],
  )

  useEffect(() => {
    let disposed = false
    let stop: (() => void) | null = null
    void subscribeSuperbotBusy((event: SuperbotBusyEvent) => {
      if (disposed) return
      if (event.operation === null) {
        clearTimer()
        commit(INITIAL_LIVE_BUSY_STATE)
        return
      }
      const now = Date.now()
      const next = applyLiveBusyOperation(stateRef.current, event.operation, now)
      syncTimer(next, now)
      commit(next)
    })
      .then((unsubscribe) => {
        if (disposed) unsubscribe()
        else stop = unsubscribe
      })
      .catch(() => {
        // Hosts without the busy event bridge still switch from snapshots.
      })
    return () => {
      disposed = true
      stop?.()
      clearTimer()
    }
  }, [clearTimer, commit, syncTimer])

  useEffect(() => {
    if (snapshotOperation === null) return
    const now = Date.now()
    const next = applyLiveBusySnapshot(stateRef.current, snapshotOperation, now)
    if (next === stateRef.current) return
    syncTimer(next, now)
    commit(next)
  }, [snapshotOperation, commit, syncTimer])

  useEffect(() => {
    clearTimer()
    commit(INITIAL_LIVE_BUSY_STATE)
  }, [resetKey, clearTimer, commit])

  return liveBusyOverride(state)
}
