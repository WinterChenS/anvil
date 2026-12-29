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
import { useI18n } from '../i18n/LanguageProvider'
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

/** The context menu's own size, so it can be kept inside a 116px window. */
const MENU_W = 100
const MENU_H = 86

/** How often the card reads the recorder. */
const POLL_MS = 1000
/** The transcript moves slower than the clock; nobody needs 1 Hz text. */
const LIVE_MS = 2000

interface Preferences {
  resolved?: string
}

export default function Overlay() {
  const { t } = useI18n()
  const params = new URLSearchParams(window.location.search)
  const preview = params.get('preview') === '1'

  const [snapshot, setSnapshot] = useState<RecordingSnapshot>(
    preview
      ? { ...IDLE, recordingId: 'preview', meetingId: 'preview', state: 'recording', activeMs: 252_000, revision: 1 }
      : IDLE,
  )
  const [live, setLive] = useState<LiveView>(EMPTY_LIVE)
  const previewLive: LiveView = {
    lines: [
      { atMs: 212_000, text: t('overlay.preview.line1') },
      { atMs: 240_000, text: t('overlay.preview.line2') },
    ],
    coveredMs: 240_000,
    lagging: false,
  }
  const liveView = preview ? previewLive : live
  const [collapsed, setCollapsed] = useState(params.get('shape') === 'square')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const revision = useRef(0)
  const host = isTauriHost()
  const [menu, setMenu] = useState<{ x: number; y: number } | null>(null)
  const press = useRef<{ x: number; y: number } | null>(null)
  /** Last left press, for the double-click the platform will not report. */
  const lastTap = useRef<{ at: number; x: number; y: number } | null>(null)
  /** The press that opened the menu must not also close it: on Windows the
   *  down event can arrive after the context menu event. */
  const ignoreCloseUntil = useRef(0)
  const dragging = useRef(false)

  // Drag by hand instead of with `-webkit-app-region: drag`: the platform's drag
  // loop swallows the second click, which is why a double click never reached
  // the page. Here a press only becomes a drag once the pointer has moved.
  const beginPress = (event: React.PointerEvent) => {
    // The webview's own context menu is off, and on some engines that also means
    // no `contextmenu` event reaches the page: ask on the right press instead.
    if (event.button === 2) {
      event.preventDefault()
      ignoreCloseUntil.current = Date.now() + 250
      setMenu({ x: event.clientX, y: event.clientY })
      return
    }
    if (event.button !== 0) return
    // A frameless, always-on-top window does not get a `dblclick`: the presses
    // arrive one by one. Two of them, close in time and place, are a double
    // click — detected here rather than waited for.
    const now = Date.now()
    const tap = lastTap.current
    if (tap && now - tap.at < 400 && Math.hypot(event.screenX - tap.x, event.screenY - tap.y) < 6) {
      lastTap.current = null
      press.current = null
      back()
      return
    }
    lastTap.current = { at: now, x: event.screenX, y: event.screenY }
    press.current = { x: event.screenX, y: event.screenY }
  }
  const maybeDrag = (event: React.PointerEvent) => {
    const start = press.current
    if (!start || dragging.current || event.buttons === 0) return
    if (Math.hypot(event.screenX - start.x, event.screenY - start.y) < 4) return
    dragging.current = true
    void invokeHost('plugin:window|start_dragging', { label: 'meeting-overlay' }).catch(() => {
      dragging.current = false
    })
  }
  const endPress = () => {
    press.current = null
    // The flag clears after the click, so a double click is not read as a drag.
    window.setTimeout(() => {
      dragging.current = false
    }, 0)
  }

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
  const menuOpen = menu !== null

  useEffect(() => {
    if (!menuOpen) return
    const close = () => {
      if (Date.now() < ignoreCloseUntil.current) return
      setMenu(null)
    }
    const onKey = (event: KeyboardEvent) => {
      if (event.key === 'Escape') close()
    }
    // Capture on both, so a click on a menu item still runs its action first.
    window.addEventListener('pointerdown', close, true)
    window.addEventListener('keydown', onKey)
    return () => {
      window.removeEventListener('pointerdown', close, true)
      window.removeEventListener('keydown', onKey)
    }
  }, [menuOpen])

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
  const status = error ? error : paused ? t('overlay.status.paused') : t('overlay.status.recording')

  const pauseButton = (label: string) => (
    <button
      type="button"
      className="ov-btn"
      onClick={() => void toggle()}
      disabled={busy}
      aria-label={paused ? t('overlay.resume') : t('overlay.pause')}
      title={`${paused ? t('overlay.resumeShort') : t('overlay.pauseShort')} · ${label}`}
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
      aria-label={t('overlay.stop')}
      title={`${t('overlay.stopShort')} · ${label}`}
    >
      <svg viewBox="0 0 24 24" width="12" height="12" aria-hidden="true">
        <rect x="6.5" y="6.5" width="11" height="11" rx="2" fill="currentColor" />
      </svg>
    </button>
  )

  // The right-click menu replaces the webview's own. A frameless window has no
  // other way to reach 回到主窗口 once the arrow button is gone.
  const contextMenu = () =>
    menu && (
      <div
        className="ov-menu"
        role="menu"
        // The menu lives inside the window, and the window is small: it is
        // clamped so every item stays reachable in both shapes.
        style={{
          left: Math.max(4, Math.min(menu.x, window.innerWidth - MENU_W - 4)),
          top: Math.max(4, Math.min(menu.y, window.innerHeight - MENU_H - 4)),
        }}
      >
        <button type="button" role="menuitem" onClick={back}>
          {t('overlay.backToMain')}
        </button>
        <button
          type="button"
          role="menuitem"
          onClick={() => void toggle()}
          disabled={busy}
        >
          {paused ? t('overlay.resume') : t('overlay.pause')}
        </button>
        <button
          type="button"
          role="menuitem"
          className="is-danger"
          onClick={() => void stop()}
          disabled={busy}
        >
          {t('overlay.stopAndSave')}
        </button>
      </div>
    )

  // Folded: one square holding everything — the clock, the expand button and the
  // two controls. A double click asks for the meeting back.
  if (collapsed) {
    return (
      <div
        className="ov-shell"
        onPointerDown={beginPress}
        onPointerMove={maybeDrag}
        onPointerUp={endPress}
        onDoubleClick={back}
        onContextMenu={(event) => {
          event.preventDefault()
          setMenu({ x: event.clientX, y: event.clientY })
        }}
        title={t('overlay.openMeeting')}
      >
        <div className="ov-square" data-paused={paused}>
          <button
            type="button"
            className="ov-expand"
            onClick={() => reshape(false)}
            onPointerDown={(event) => event.stopPropagation()}
            aria-label={t('overlay.expand')}
            title={t('overlay.expand')}
          >
            <svg viewBox="0 0 24 24" width="12" height="12" aria-hidden="true">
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
          <span className="ov-square-meta">
            <span className={paused ? 'ov-dot ov-dot-paused' : 'ov-dot'} aria-hidden="true" />
            <span className="ov-square-time">{clock}</span>
          </span>
          <span className="ov-square-actions">
            {pauseButton(status)}
            {stopButton(status)}
          </span>
          <span className="ov-sr">{status}</span>
        </div>
        {contextMenu()}
      </div>
    )
  }

  const partial = liveView.partial?.trim() ?? ''
  // The card holds two transcript rows: when an unconfirmed partial arrives it
  // takes the last row, and only one committed line stays above it.
  const recent = liveView.lines.slice(partial ? -1 : -2)

  return (
    <div
      className="ov-card"
      data-paused={paused}
      onPointerDown={beginPress}
      onPointerMove={maybeDrag}
      onPointerUp={endPress}
      onDoubleClick={back}
      onContextMenu={(event) => {
        event.preventDefault()
        setMenu({ x: event.clientX, y: event.clientY })
      }}
      title={t('overlay.openMeeting')}
    >
      <div className="ov-row">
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
            aria-label={t('overlay.collapse')}
            title={t('overlay.collapse')}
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

      <div className="ov-lines" aria-live="off">
        {recent.length === 0 && !partial ? (
          <p className="ov-line ov-line-muted">
            {liveView.error
              ? t('overlay.transcriptError', { error: liveView.error })
              : t('overlay.listening')}
          </p>
        ) : (
          <>
            {recent.map((line, index) => (
              <p className="ov-line" key={`${line.atMs}-${index}`}>
                <span className="ov-line-time">{formatDuration(line.atMs)}</span>
                <span className="ov-line-text">{line.text}</span>
              </p>
            ))}
            {partial ? (
              <p className="ov-line ov-line-partial" data-testid="ov-partial">
                <span className="ov-line-tag">{t('overlay.recognizing')}</span>
                <span className="ov-line-text">{partial}</span>
              </p>
            ) : null}
          </>
        )}
      </div>
      {contextMenu()}
    </div>
  )
}
