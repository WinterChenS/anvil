// The one recording the whole app shares.
//
// The recorder lives in the host, so the page is a view: every consumer polls
// the same snapshot and applies the same revision guard. Two things this buys
// that a page-local state could not:
//
// * leaving `/meetings` cannot stop a recording — the snapshot is still there
//   when the next page asks for it;
// * the floating control and the meetings page cannot disagree, because there
//   is one copy and the older revision is dropped.

import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from 'react'
import {
  errorCode,
  hasMeetingHost,
  pauseRecording,
  recordingSnapshot,
  resumeRecording,
  startMeeting,
  stopRecording,
  type Meeting,
  type RecordingSnapshot,
} from './client'

/** The empty snapshot: no recording, and nothing to act on. */
export const IDLE_SNAPSHOT: RecordingSnapshot = {
  recordingId: '',
  meetingId: '',
  mode: '',
  state: 'idle',
  activeMs: 0,
  micLevel: 0,
  systemLevel: 0,
  errors: [],
  revision: 0,
}

/** How often the page asks the host. The host is the clock, not this timer. */
const POLL_MS = 1000

export interface StartRequest {
  mode?: string
  inputDevice?: string
  outputDevice?: string
  title?: string
}

interface RecordingValue {
  snapshot: RecordingSnapshot
  /** The host is starting, saving or already changing state. */
  busy: boolean
  /** Last failure, as a stable code the page translates. */
  error: string | null
  /** True while a recording (paused or not) is being captured. */
  active: boolean
  start: (request: StartRequest) => Promise<boolean>
  pause: () => Promise<void>
  resume: () => Promise<void>
  stop: () => Promise<Meeting | null>
  reload: () => Promise<void>
  clearError: () => void
}

const RecordingContext = createContext<RecordingValue | null>(null)

export function RecordingProvider({ children }: { children: ReactNode }) {
  const [snapshot, setSnapshot] = useState<RecordingSnapshot>(IDLE_SNAPSHOT)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const revision = useRef(0)
  const host = hasMeetingHost()

  /** Apply a snapshot only if it is newer than what is on screen. */
  const apply = useCallback((next: RecordingSnapshot) => {
    if (!next || next.revision < revision.current) return
    revision.current = next.revision
    setSnapshot(next)
  }, [])

  const reload = useCallback(async () => {
    if (!host) return
    try {
      apply(await recordingSnapshot())
    } catch {
      // A host that cannot answer is not an error the user needs to see: the
      // page falls back to the idle snapshot it already has.
    }
  }, [apply, host])

  useEffect(() => {
    if (!host) return
    void reload()
    const timer = window.setInterval(() => void reload(), POLL_MS)
    return () => window.clearInterval(timer)
  }, [host, reload])

  const start = useCallback(
    async (request: StartRequest) => {
      setBusy(true)
      setError(null)
      try {
        apply(await startMeeting(request))
        return true
      } catch (failure) {
        setError(errorCode(failure))
        return false
      } finally {
        setBusy(false)
      }
    },
    [apply],
  )

  const pause = useCallback(async () => {
    if (!snapshot.recordingId) return
    setBusy(true)
    try {
      apply(await pauseRecording(snapshot.recordingId))
    } catch (failure) {
      setError(errorCode(failure))
    } finally {
      setBusy(false)
    }
  }, [apply, snapshot.recordingId])

  const resume = useCallback(async () => {
    if (!snapshot.recordingId) return
    setBusy(true)
    try {
      apply(await resumeRecording(snapshot.recordingId))
    } catch (failure) {
      setError(errorCode(failure))
    } finally {
      setBusy(false)
    }
  }, [apply, snapshot.recordingId])

  const stop = useCallback(async () => {
    if (!snapshot.recordingId) return null
    setBusy(true)
    try {
      const meeting = await stopRecording(snapshot.recordingId)
      // The host has sealed the file; the next poll reports `idle`.
      await reload()
      return meeting
    } catch (failure) {
      setError(errorCode(failure))
      await reload()
      return null
    } finally {
      setBusy(false)
    }
  }, [reload, snapshot.recordingId])

  const value = useMemo<RecordingValue>(
    () => ({
      snapshot,
      busy,
      error,
      active: snapshot.state !== 'idle' && snapshot.recordingId !== '',
      start,
      pause,
      resume,
      stop,
      reload,
      clearError: () => setError(null),
    }),
    [busy, error, pause, reload, resume, snapshot, start, stop],
  )

  return <RecordingContext.Provider value={value}>{children}</RecordingContext.Provider>
}

/** The shared recording state. Must be used inside {@link RecordingProvider}. */
export function useRecording(): RecordingValue {
  const value = useContext(RecordingContext)
  if (!value) throw new Error('useRecording needs a RecordingProvider above it')
  return value
}

/**
 * The effective length of the recording being shown, in milliseconds.
 *
 * The host's `activeMs` is the truth and arrives once a second; between polls
 * the page advances its own copy so the clock does not visibly stall. A paused
 * recording does not advance at all.
 */
export function useElapsedMs(snapshot: RecordingSnapshot): number {
  const recording = snapshot.state === 'recording'
  const [arrivedAt, setArrivedAt] = useState(() => Date.now())
  const [, setTick] = useState(0)

  // Each new revision is a fresh reading from the host: restart the local
  // second from the moment it landed.
  useEffect(() => {
    setArrivedAt(Date.now())
  }, [snapshot.revision])

  useEffect(() => {
    if (!recording) return
    const timer = window.setInterval(() => setTick((value) => value + 1), 250)
    return () => window.clearInterval(timer)
  }, [recording])

  if (!recording) return snapshot.activeMs
  // Never run more than one poll ahead of the host: the extra is display only.
  const sincePoll = Math.min(Math.max(0, Date.now() - arrivedAt), POLL_MS)
  return snapshot.activeMs + sincePoll
}
