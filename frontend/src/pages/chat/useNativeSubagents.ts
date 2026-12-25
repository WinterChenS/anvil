// Polling and control plumbing for host-owned native sub-agent runs.
//
// The panel only talks to two typed host commands: a throttled, read-only
// status read (`native_subagents_status`, with optional bounded `reattach` for
// one run) and an explicit trusted-UI control (`native_subagents_control`).
// There is no log scan on panel open, no polling while the panel is closed or
// the conversation is a sample, and no automatic resume/replay.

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

  const clientRef = useRef(client)
  clientRef.current = client
  const sessionRef = useRef(sessionId)
  sessionRef.current = sessionId
  const activeRef = useRef(Boolean(sessionId) && !sample && active)
  activeRef.current = Boolean(sessionId) && !sample && active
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
    setRuns([])
    setError(null)
    setBusy(null)
    setReceipt(null)
    if (!sessionId || sample) return
  }, [sessionId, sample])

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
    if (sample || !sessionId || !active) return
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
  }, [sample, sessionId, active, refresh])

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
