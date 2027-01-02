// Polling and control plumbing for host-owned native sub-agent runs.
//
// The panel only talks to two typed host commands: a throttled, read-only
// status read (`native_subagents_status`, with optional bounded `reattach` for
// one run) and an explicit trusted-UI control (`native_subagents_control`).
// There is no log scan on panel open, no polling for a sample/sessionless view,
// no automatic resume/replay, and leftover non-terminal local rows only extend
// polling for a bounded window after the panel/turn activity ends.

import { useCallback, useEffect, useRef, useState } from 'react'
import {
  describeSessionError,
  nativeSubagentControl,
  nativeSubagentStatus,
  type NativeControlAction,
  type NativeControlInput,
  type NativeControlReceipt,
  type NativeRunView,
} from '../../chat/client'

/** Background status read interval while the panel/drawer is open. */
export const NATIVE_STATUS_POLL_MS = 4_000
/** Minimum gap between read-only status reads (manual refresh throttle). */
export const NATIVE_STATUS_MIN_INTERVAL_MS = 1_500
/**
 * How long leftover non-terminal local rows may keep the poller alive after
 * the turn and panel/trigger are gone. A stale `pending`/`unknown` row must
 * not poll forever.
 */
export const NATIVE_STATUS_PENDING_TIMEOUT_MS = 10 * 60_000

/** Host terminal states; anything else still needs the host to settle it. */
const NATIVE_TERMINAL_STATES: ReadonlySet<string> = new Set([
  'completed',
  'failed',
  'cancelled',
  'timed_out',
  'interrupted',
])

export function isNativeRunTerminal(state: string): boolean {
  return NATIVE_TERMINAL_STATES.has(state)
}

export interface NativeSubagentsClient {
  status: (input: { sessionId: string; runId?: string; reattach?: boolean }) => Promise<NativeRunView[]>
  control: (input: {
    sessionId: string
    runId: string
    action: NativeControlAction
    approvalId: string
    confirm: boolean
    newRunId?: string
  } & NativeControlInput) => Promise<NativeControlReceipt>
}

const defaultClient: NativeSubagentsClient = {
  status: (input) =>
    nativeSubagentStatus(input.sessionId, {
      ...(input.runId ? { runId: input.runId } : {}),
      ...(input.reattach ? { reattach: true } : {}),
    }),
  control: (input) => nativeSubagentControl(input),
}

let approvalSequence = 0
function nextApprovalId(): string {
  approvalSequence += 1
  const random =
    typeof globalThis.crypto !== 'undefined' && typeof globalThis.crypto.randomUUID === 'function'
      ? globalThis.crypto.randomUUID()
      : `${Date.now().toString(36)}-${approvalSequence.toString(36)}`
  return `ui-${random}-${approvalSequence}`
}

export interface UseNativeSubagentsOptions {
  sessionId: string | null
  sample: boolean
  /** True while the sub-agent panel or drawer is visible. */
  active: boolean
  client?: NativeSubagentsClient
}

export interface NativeSubagentsState {
  runs: NativeRunView[]
  error: string | null
  /** `runId:action` while one control request is in flight. */
  busy: string | null
  receipt: NativeControlReceipt | null
  refresh: (force?: boolean) => Promise<void>
  reattach: (runId: string) => Promise<void>
  control: (
    runId: string,
    action: NativeControlAction,
    input?: NativeControlInput,
  ) => Promise<NativeControlReceipt | null>
  clearReceipt: () => void
}

export function useNativeSubagents({
  sessionId,
  sample,
  active,
  client = defaultClient,
}: UseNativeSubagentsOptions): NativeSubagentsState {
  const [runs, setRuns] = useState<NativeRunView[]>([])
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState<string | null>(null)
  const [receipt, setReceipt] = useState<NativeControlReceipt | null>(null)
  const hasPendingRuns = runs.some((row) => !isNativeRunTerminal(row.state))
  const [pendingExpired, setPendingExpired] = useState(false)

  const clientRef = useRef(client)
  clientRef.current = client
  const sessionRef = useRef(sessionId)
  sessionRef.current = sessionId
  const pendingSinceRef = useRef<number | null>(null)
  // Poll when the page asks for it or while any local run is still
  // non-terminal; sample and sessionless views never poll.
  const polling = Boolean(sessionId) && !sample && (active || (hasPendingRuns && !pendingExpired))
  const activeRef = useRef(polling)
  activeRef.current = polling
  const generationRef = useRef(0)
  const lastFetchRef = useRef(Number.NEGATIVE_INFINITY)
  const busyRef = useRef<string | null>(null)
  const previousSessionRef = useRef<string | null>(null)

  // A new conversation (or leaving the page) must never inherit the previous
  // session's native runs, error or control receipt.
  useEffect(() => {
    if (previousSessionRef.current === sessionId) return
    previousSessionRef.current = sessionId
    generationRef.current += 1
    lastFetchRef.current = Number.NEGATIVE_INFINITY
    busyRef.current = null
    pendingSinceRef.current = null
    setPendingExpired(false)
    setRuns([])
    setError(null)
    setBusy(null)
    setReceipt(null)
    if (!sessionId || sample) return
  }, [sessionId, sample])

  // Bound how long leftover non-terminal rows can extend polling on their own.
  useEffect(() => {
    if (sample || !sessionId || !hasPendingRuns) {
      pendingSinceRef.current = null
      setPendingExpired(false)
      return
    }
    if (pendingSinceRef.current === null) pendingSinceRef.current = Date.now()
    const remaining = NATIVE_STATUS_PENDING_TIMEOUT_MS - (Date.now() - pendingSinceRef.current)
    if (remaining <= 0) {
      setPendingExpired(true)
      return
    }
    const timer = window.setTimeout(() => setPendingExpired(true), remaining)
    return () => window.clearTimeout(timer)
  }, [sample, sessionId, hasPendingRuns])

  const refresh = useCallback(async (force = false) => {
    const current = sessionRef.current
    if (!current || !activeRef.current) return
    const now = Date.now()
    if (!force && now - lastFetchRef.current < NATIVE_STATUS_MIN_INTERVAL_MS) return
    lastFetchRef.current = now
    const generation = generationRef.current
    try {
      const rows = await clientRef.current.status({ sessionId: current })
      if (generation !== generationRef.current) return
      setRuns(Array.isArray(rows) ? rows : [])
      setError(null)
    } catch (cause) {
      if (generation !== generationRef.current) return
      setError(describeSessionError(cause))
    }
  }, [])

  useEffect(() => {
    if (!polling) return
    let disposed = false
    void refresh(true)
    const timer = window.setInterval(() => {
      if (disposed) return
      if (typeof document !== 'undefined' && document.hidden) return
      void refresh(false)
    }, NATIVE_STATUS_POLL_MS)
    return () => {
      disposed = true
      window.clearInterval(timer)
    }
  }, [polling, sessionId, refresh])

  const reattach = useCallback(async (runId: string) => {
    const current = sessionRef.current
    if (!current) return
    const generation = generationRef.current
    const key = `reattach:${runId}`
    busyRef.current = key
    setBusy(key)
    setError(null)
    try {
      const rows = await clientRef.current.status({
        sessionId: current,
        runId,
        reattach: true,
      })
      if (generation !== generationRef.current) return
      setRuns(Array.isArray(rows) ? rows : [])
      lastFetchRef.current = Date.now()
    } catch (cause) {
      if (generation !== generationRef.current) return
      setError(describeSessionError(cause))
    } finally {
      if (generation === generationRef.current) {
        busyRef.current = null
        setBusy(null)
      }
    }
  }, [])

  const control = useCallback(
    async (
      runId: string,
      action: NativeControlAction,
      input?: NativeControlInput,
    ): Promise<NativeControlReceipt | null> => {
      const current = sessionRef.current
      if (!current) return null
      if (busyRef.current) return null
      const generation = generationRef.current
      const key = `${runId}:${action}`
      busyRef.current = key
      setBusy(key)
      setError(null)
      try {
        const result = await clientRef.current.control({
          sessionId: current,
          runId,
          action,
          approvalId: nextApprovalId(),
          confirm: true,
          ...(input?.mode ? { mode: input.mode } : {}),
          ...(input?.message ? { message: input.message } : {}),
          ...(typeof input?.targetIndex === 'number' ? { targetIndex: input.targetIndex } : {}),
          ...(input?.childId ? { childId: input.childId } : {}),
          ...(input?.newRunId ? { newRunId: input.newRunId } : {}),
        })
        if (generation !== generationRef.current) return null
        setReceipt(result)
        // A stop/interrupt receipt updates the binding state immediately; the
        // next throttled poll confirms the authoritative observation. Resume is
        // a validated plan only and leaves the run state untouched.
        if (action !== 'resume') {
          setRuns((previous) =>
            previous.map((row) =>
              row.runId === runId
                ? { ...row, state: result.state, requiresUserAction: true }
                : row,
            ),
          )
        }
        return result
      } catch (cause) {
        if (generation !== generationRef.current) return null
        setError(describeSessionError(cause))
        return null
      } finally {
        if (generation === generationRef.current) {
          busyRef.current = null
          setBusy(null)
        }
      }
    },
    [],
  )

  const clearReceipt = useCallback(() => setReceipt(null), [])

  return { runs, error, busy, receipt, refresh, reattach, control, clearReceipt }
}
