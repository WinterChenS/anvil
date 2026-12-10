// The floating recorder's card.
//
// Two states, both decided by the host:
//
// * **free** — a small card: the clock, the state, the last two transcribed
//   lines, and the controls;
// * **docked** — dragged against a screen edge, it collapses to a sliver that
//   keeps only the clock and fades into the desktop.
//
// Everything is semi-transparent so the meeting underneath stays readable, and
// the whole card is a drag handle except the buttons.

import { useCallback, useEffect, useRef, useState } from 'react'
import { invokeHost, isTauriHost } from '../host/tauri'
import {
  errorCode,
  formatDuration,
  meetingOverlay,
  meetingOverlayFocus,
  onMeetingDock,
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

type Edge = 'top' | 'left' | 'right' | null

interface Preferences {
  resolved?: string
}

export default function Overlay() {
  const params = new URLSearchParams(window.location.search)
  const preview = params.get('preview') === '1'
  const previewEdge = params.get('dock') as Edge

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
  const [edge, setEdge] = useState<Edge>(preview ? previewEdge : null)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const revision = useRef(0)
  const host = isTauriHost()

  const apply = useCallback(
    (next: RecordingSnapshot) => {
      if (!next) return
      setSnapshot((current) => {
        // A different recording is always the newer truth; within one, the
        // revision decides. Same rule as the meeting page, so the two agree.
        if (next.recordingId === current.recordingId && next.revision < revision.current) return current
        revision.current = next.revision
        return next
      })
    },
    [],
  )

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

  // Ask once on mount: an event sent while this page was still loading is gone,
  // and the host docks the card before the page can listen.
  useEffect(() => {
    if (!host || preview) return
    void meetingOverlay()
      .then((view: { edge?: 'left' | 'right' | null }) => setEdge(view.edge ?? null))
      .catch(() => {})
  }, [host, preview])

  useEffect(() => {
    if (!host || preview) return
    let off: (() => void) | undefined
    void onMeetingDock((payload) => setEdge(payload.edge as Edge))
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

  if (!host || snapshot.state === 'idle' || snapshot.recordingId === '') {
    return null
  }

  const clock = formatDuration(snapshot.activeMs)

  // Docked: the clock, and nothing else. Each edge lays it out differently — a
  // strip along the top is wide, a strip along a side is tall and reads
  // vertically — so the page and the host agree on the shape, not just the edge.
  if (edge) {
    return (
      <div className="ov-sliver" data-edge={edge} data-tauri-drag-region title="Anvil 录音">
        <span className={paused ? 'ov-dot ov-dot-paused' : 'ov-dot'} aria-hidden="true" />
        {/* Vertical writing mode, not a CSS transform: the strip is tall, and
            the clock reads straight down it without fighting the layout. */}
        <span className="ov-time">{clock}</span>
        <span className="ov-sr">{paused ? '已暂停' : '录音中'}</span>
      </div>
    )
  }

  const recent = live.lines.slice(-2)

  return (
    <div className="ov-card" data-paused={paused}>
      <div className="ov-row" data-tauri-drag-region>
        <span className={paused ? 'ov-dot ov-dot-paused' : 'ov-dot'} aria-hidden="true" />
        <span className="ov-time">{clock}</span>
        <span className="ov-state">{error ? error : paused ? '已暂停' : '录音中'}</span>
        <span className="ov-actions">
          <button
            type="button"
            className="ov-btn"
            onClick={() => void toggle()}
            disabled={busy}
            aria-label={paused ? '继续录音' : '暂停录音'}
            title={paused ? '继续录音' : '暂停录音'}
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
          <button
            type="button"
            className="ov-btn ov-stop"
            onClick={() => void stop()}
            disabled={busy}
            aria-label="结束录音"
            title="结束录音"
          >
            <svg viewBox="0 0 24 24" width="12" height="12" aria-hidden="true">
              <rect x="6.5" y="6.5" width="11" height="11" rx="2" fill="currentColor" />
            </svg>
          </button>
          <button
            type="button"
            className="ov-btn ov-quiet"
            onClick={back}
            aria-label="回到会议"
            title="回到会议"
          >
            <svg viewBox="0 0 24 24" width="13" height="13" aria-hidden="true">
              <path
                d="M9 5l7 7-7 7"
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
