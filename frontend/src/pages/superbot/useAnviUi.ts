// React hook that keeps the trusted Anvi UI snapshot fresh.
//
// Reads `anvi_ui_snapshot` on mount, on host invalidation
// (`anvil://anvi-changed`) and whenever the page asks for a refresh. A failed
// read keeps the last good snapshot and surfaces a retryable error instead of
// discarding what the user was looking at. Stale responses from an older
// request never overwrite a newer one, and unmounting unsubscribes.

import { useCallback, useEffect, useRef, useState } from 'react'
import {
  anviUiError,
  emptyAnviUiSnapshot,
  hasAnviUiHost,
  loadAnviUiSnapshot,
  subscribeAnviChanged,
  type AnviUiSnapshot,
} from './anviClient'

export type AnviUiReadFailure = { kind: 'host' } | { kind: 'error'; message: string }

export interface AnviUiReadState {
  snapshot: AnviUiSnapshot
  loading: boolean
  error: AnviUiReadFailure | null
}

export function useAnviUi(initialRevision = 0): AnviUiReadState & { refresh: () => void } {
  const [snapshot, setSnapshot] = useState<AnviUiSnapshot>(() => emptyAnviUiSnapshot())
  const [loading, setLoading] = useState(true)
  const [error, setError] = useState<AnviUiReadFailure | null>(null)
  const mountedRef = useRef(true)
  const seqRef = useRef(0)
  const appliedSeqRef = useRef(0)
  const hasSnapshotRef = useRef(false)

  const load = useCallback(async () => {
    if (!mountedRef.current) return
    if (!hasAnviUiHost()) {
      appliedSeqRef.current = ++seqRef.current
      setLoading(false)
      setError({ kind: 'host' })
      return
    }
    const token = ++seqRef.current
    if (!hasSnapshotRef.current) setLoading(true)
    try {
      const next = await loadAnviUiSnapshot()
      if (!mountedRef.current || token < appliedSeqRef.current) return
      appliedSeqRef.current = token
      hasSnapshotRef.current = true
      setSnapshot(next)
      setError(null)
      setLoading(false)
    } catch (cause) {
      if (!mountedRef.current || token < appliedSeqRef.current) return
      appliedSeqRef.current = token
      setError({ kind: 'error', message: anviUiError(cause) })
      setLoading(false)
    }
  }, [])

  const refresh = useCallback(() => {
    void load()
  }, [load])

  useEffect(() => {
    mountedRef.current = true
    void load()
    return () => {
      mountedRef.current = false
    }
  }, [load, initialRevision])

  useEffect(() => {
    if (!hasAnviUiHost()) return
    let disposed = false
    let stop: (() => void) | null = null
    subscribeAnviChanged(() => {
      if (!disposed) void load()
    })
      .then((unlisten) => {
        if (disposed) unlisten()
        else stop = unlisten
      })
      .catch(() => {
        // Hosts without the invalidation bridge still refresh on demand.
      })
    return () => {
      disposed = true
      stop?.()
    }
  }, [load])

  return { snapshot, loading, error, refresh }
}
