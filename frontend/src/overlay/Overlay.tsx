// The floating recorder's page.
//
// Two shapes, decided by the host and mirrored here:
//
// * **card** — the clock, the state, the last two transcribed lines, and the
//   controls; a 缩小 button in the top-right folds it away;
// * **square** — the clock alone, with a 放大 button to open it again, and the
//   pause/stop buttons underneath.
//
// There is no snapping any more: it docked itself to screen edges, which made it
// hard to pull back out. The reader puts it where they want it.
//
// Double-clicking either shape asks for the main window. Everything is
// semi-transparent so the meeting underneath stays readable, and the surfaces
// are drag handles except the buttons.

import { useCallback, useEffect, useRef, useState } from 'react'
import { invokeHost, isTauriHost } from '../host/tauri'
import {
  errorCode,
  formatDuration,
  meetingOverlay,
  meetingOverlayCollapse,
  meetingOverlayFocus,
  onMeetingOverlayShape,
  pauseRecording,
  recordingSnapshot,
  resumeRecording,
  stopRecording,
  meetingLiveTranscript,
  type LiveView,
  type RecordingSnapshot,
} from '../meetings/client'

const IDLE: RecordingSnapshot = {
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

const EMPTY_LIVE: LiveView = { lines: [], coveredMs: 0, lagging: false }

/** How often the card reads the recorder. */
const POLL_MS = 1000
/** The transcript moves slower than the clock; nobody needs 1 Hz text. */
const LIVE_MS = 2000

interface Preferences {
  resolved?: string
}

export default function Overlay() {
  const params = new URLSearchParams(window.location.search)
  const preview = params.get('preview') === '1'

  const [snapshot, setSnapshot] = useState<RecordingSnapshot>(
    preview
      ? { ...IDLE, recordingId: 'preview', meetingId: 'preview', state: 'recording', activeMs: 252_000, revision: 1 }
      : IDLE,
  )
  const [live, setLive] = useState<LiveView>(
    preview
      ? {
          lines: [
            { atMs: 212_000, text: '华东区的迁移原计划周五完成，现在卡在对方防火墙策略上。' },
            { atMs: 240_000, text: '那先顺延到下周二，负责人还是李工。' },
          ],
          coveredMs: 240_000,
          lagging: false,
        }
      : EMPTY_LIVE,
  )
  const [collapsed, setCollapsed] = useState(params.get('shape') === 'square')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const revision = useRef(0)
  const host = isTauriHost()

  const apply = useCallback((next: RecordingSnapshot) => {
    if (!next) return
    setSnapshot((current) => {
      // A different recording is always the newer truth; within one, the
      // revision decides. Same rule as the meeting page, so the two agree.
      if (next.recordingId === current.recordingId && next.revision < revision.current) return current
      revision.current = next.revision
      return next
    })
  }, [])

  useEffect(() => {
    if (!host || preview) return
    let alive = true
    const read = async () => {
      try {
        const [state, lines] = await Promise.all([
          recordingSnapshot(),
          meetingLiveTranscript().catch(() => EMPTY_LIVE),
        ])
        if (!alive) return
        apply(state)
        setLive(lines)
      } catch {
        // The host is shutting down; its poller hides the window.
      }
    }
    void read()
    const clock = window.setInterval(() => void read(), POLL_MS)
    const text = window.setInterval(() => {
      void meetingLiveTranscript()
        .then((lines) => alive && setLive(lines))
        .catch(() => {})
    }, LIVE_MS)
    return () => {
      alive = false
      window.clearInterval(clock)
      window.clearInterval(text)
    }
  }, [apply, host, preview])

  // Ask once on mount: the host reshapes the window before the page can listen,
  // so an event sent while this page was still loading would be lost.
  useEffect(() => {
    if (!host || preview) return
    void meetingOverlay()
      .then((view: { collapsed?: boolean }) => setCollapsed(Boolean(view.collapsed)))
      .catch(() => {})
  }, [host, preview])

  useEffect(() => {
    if (!host || preview) return
    let off: (() => void) | undefined
    void onMeetingOverlayShape((payload) => setCollapsed(payload.collapsed))
      .then((unlisten) => {
        off = unlisten
      })
      .catch(() => {})
    return () => off?.()
  }, [host, preview])

  useEffect(() => {
    if (!host) return
    void invokeHost<Preferences>('get_preferences')
      .then((prefs: Preferences) => {
        if (prefs?.resolved) document.documentElement.dataset.theme = prefs.resolved
      })
      .catch(() => {})
  }, [host])

  const paused = snapshot.state === 'paused'

  const act = async (run: () => Promise<unknown>) => {
    setBusy(true)
    setError(null)
    try {
      await run()
      apply(await recordingSnapshot())
    } catch (failure) {
      setError(errorCode(failure))
    } finally {
      setBusy(false)
    }
  }

  const toggle = () =>
    act(() => (paused ? resumeRecording(snapshot.recordingId) : pauseRecording(snapshot.recordingId)))
  const stop = () => act(() => stopRecording(snapshot.recordingId))
  const back = () => void meetingOverlayFocus(snapshot.meetingId).catch(() => {})
  const reshape = (next: boolean) => {
    setCollapsed(next)
    void meetingOverlayCollapse(next).catch(() => setCollapsed(!next))
  }

  if (!host || snapshot.state === 'idle' || snapshot.recordingId === '') {
    return null
  }

  const clock = formatDuration(snapshot.activeMs)
  const status = error ? error : paused ? '已暂停' : '录音中'

  const pauseButton = (label: string) => (
    <button
      type="button"
      className="ov-btn"
      onClick={() => void toggle()}
      disabled={busy}
      aria-label={paused ? '继续录音' : '暂停录音'}
      title={`${paused ? '继续' : '暂停'} · ${label}`}
    >
      {paused ? (
        <svg viewBox="0 0 24 24" width="13" height="13" aria-hidden="true">
          <path d="M8 5.5l10 6.5-10 6.5z" fill="currentColor" />
        </svg>
      ) : (
        <svg viewBox="0 0 24 24" width="13" height="13" aria-hidden="true">
          <rect x="7" y="6" width="3.4" height="12" rx="1" fill="currentColor" />
          <rect x="13.6" y="6" width="3.4" height="12" rx="1" fill="currentColor" />
        </svg>
      )}
    </button>
  )

  const stopButton = (label: string) => (
    <button
      type="button"
      className="ov-btn ov-stop"
      onClick={() => void stop()}
      disabled={busy}
      aria-label="结束录音"
      title={`结束 · ${label}`}
    >
      <svg viewBox="0 0 24 24" width="12" height="12" aria-hidden="true">
        <rect x="6.5" y="6.5" width="11" height="11" rx="2" fill="currentColor" />
      </svg>
    </button>
  )

  // Folded: a square holding the clock, with the two buttons under it. A double
  // click asks for the meeting back.
  if (collapsed) {
    return (
      <div className="ov-shell" onDoubleClick={back} title="双击打开会议">
        <div className="ov-square" data-paused={paused} data-tauri-drag-region>
          <button
            type="button"
            className="ov-expand"
            onClick={() => reshape(false)}
            aria-label="放大"
            title="放大"
          >
            <svg viewBox="0 0 24 24" width="13" height="13" aria-hidden="true">
              <path
                d="M9 4H4v5M15 4h5v5M9 20H4v-5M15 20h5v-5"
                fill="none"
                stroke="currentColor"
                strokeWidth="1.8"
                strokeLinecap="round"
                strokeLinejoin="round"
              />
            </svg>
          </button>
          <span className={paused ? 'ov-dot ov-dot-paused' : 'ov-dot'} aria-hidden="true" />
          <span className="ov-square-time">{clock}</span>
          <span className="ov-sr">{status}</span>
        </div>
        <div className="ov-mini-actions">
          {pauseButton(status)}
          {stopButton(status)}
        </div>
      </div>
    )
  }

  const recent = live.lines.slice(-2)

  return (
    <div className="ov-card" data-paused={paused} onDoubleClick={back} title="双击打开会议">
      <div className="ov-row" data-tauri-drag-region>
        <span className={paused ? 'ov-dot ov-dot-paused' : 'ov-dot'} aria-hidden="true" />
        <span className="ov-time">{clock}</span>
        <span className="ov-state">{status}</span>
        <span className="ov-actions">
          {pauseButton(status)}
          {stopButton(status)}
          <button
            type="button"
            className="ov-btn ov-quiet"
            onClick={() => reshape(true)}
            aria-label="缩小"
            title="缩小"
          >
            <svg viewBox="0 0 24 24" width="13" height="13" aria-hidden="true">
              <path
                d="M15 4h5v5M9 20H4v-5M20 4l-6 6M4 20l6-6"
                fill="none"
                stroke="currentColor"
                strokeWidth="1.8"
                strokeLinecap="round"
                strokeLinejoin="round"
              />
            </svg>
          </button>
        </span>
      </div>

      <div className="ov-lines" data-tauri-drag-region aria-live="off">
        {recent.length === 0 ? (
          <p className="ov-line ov-line-muted">
            {live.error ? `转写暂时不可用（${live.error}）` : '正在听，第一段文字稍后出现…'}
          </p>
        ) : (
          recent.map((line, index) => (
            <p className="ov-line" key={`${line.atMs}-${index}`}>
              <span className="ov-line-time">{formatDuration(line.atMs)}</span>
              <span className="ov-line-text">{line.text}</span>
            </p>
          ))
        )}
      </div>
    </div>
  )
}
