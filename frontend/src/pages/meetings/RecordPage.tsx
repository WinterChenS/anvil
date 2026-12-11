// The recording screen: the moment of capture, not the archive.
//
// Structure follows the design: a heading with a way into the history, a card
// that holds the transcript for the recording in progress (or the one just
// finished), and the recording console across the bottom — device, language,
// mode on the left, the one big button in the middle, the actions on the right.
//
// There is no live word-by-word transcript in this build: Whisper runs after the
// file is sealed. The card says so instead of pretending to stream, and flips to
// the finished meeting's transcript as soon as the host publishes it.

import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type CSSProperties,
  type MutableRefObject,
} from 'react'
import { Link } from 'react-router-dom'
import { useI18n } from '../../i18n/LanguageProvider'
import Icon from '../../shell/Icon'
import {
  errorCode,
  formatDuration,
  formatStamp,
  hasMeetingHost,
  languageSetting,
  meetingCapabilities,
  meetingDevices,
  meetingDetail,
  meetingLevels,
  meetingLiveTranscript,
  meetingTranscript,
  showMeetingOverlay,
  type AudioDeviceInfo,
  type LanguageSetting,
  type LiveLine,
  type MeetingDetail,
  type TranscriptView,
} from '../../meetings/client'
import { useRecording } from '../../meetings/RecordingProvider'
import { errorText } from './MeetingsPage'
import './meetings.css'

/** Which source a recording takes. */
type Mode = 'dual' | 'mic'

export default function RecordPage() {
  const { t } = useI18n()
  const host = hasMeetingHost()
  const recording = useRecording()

  const [mode, setMode] = useState<Mode>('dual')
  const [inputs, setInputs] = useState<AudioDeviceInfo[]>([])
  const [outputs, setOutputs] = useState<AudioDeviceInfo[]>([])
  const [inputDevice, setInputDevice] = useState('')
  const [outputDevice, setOutputDevice] = useState('')
  const [canDual, setCanDual] = useState(false)
  const [language, setLanguage] = useState<LanguageSetting | null>(null)
  const [failure, setFailure] = useState<string | null>(null)
  const [finished, setFinished] = useState<MeetingDetail | null>(null)
  const [transcript, setTranscript] = useState<TranscriptView | null>(null)
  const [panel, setPanel] = useState(false)
  const [live, setLive] = useState<LiveLine[]>([])
  const [liveNote, setLiveNote] = useState<string | null>(null)
  const level = useRef(0)

  useEffect(() => {
    if (!panel) return
    const onKey = (event: KeyboardEvent) => {
      if (event.key === 'Escape') setPanel(false)
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [panel])

  const active = recording.active
  const paused = recording.snapshot.state === 'paused'

  useEffect(() => {
    if (!host) return
    void meetingCapabilities()
      .then((caps) => {
        setCanDual(caps.canCaptureSystem)
        if (!caps.canCaptureSystem) setMode('mic')
      })
      .catch(() => setCanDual(false))
    void meetingDevices()
      .then((devices) => {
        setInputs(devices.filter((device) => device.kind === 'input'))
        setOutputs(devices.filter((device) => device.kind === 'output'))
        setInputDevice(devices.find((d) => d.kind === 'input' && d.isDefault)?.id ?? '')
        setOutputDevice(devices.find((d) => d.kind === 'output' && d.isDefault)?.id ?? '')
      })
      .catch((error) => setFailure(errorCode(error)))
    void languageSetting()
      .then(setLanguage)
      .catch(() => {})
  }, [host])

  // When a recording ends, the console hands the meeting to the card: its
  // transcript appears here as soon as the host has published one.
  const ended = recording.snapshot.state === 'idle' && recording.snapshot.meetingId !== ''
  const reloadFinished = useCallback(async () => {
    const meetingId = recording.snapshot.meetingId
    if (!meetingId) return
    try {
      const detail = await meetingDetail(meetingId)
      setFinished(detail)
      if (detail.meeting.activeTranscriptVersion > 0) {
        setTranscript(await meetingTranscript(meetingId, detail.meeting.activeTranscriptVersion))
      } else {
        setTranscript(null)
      }
    } catch {
      // The meeting was deleted, or the host is shutting down.
    }
  }, [recording.snapshot.meetingId])

  useEffect(() => {
    if (!host) return
    const meetingId = recording.snapshot.meetingId
    if (!meetingId) return
    void reloadFinished()
    const timer = window.setInterval(() => void reloadFinished(), ended ? 3000 : 1500)
    return () => window.clearInterval(timer)
  }, [ended, host, recording.snapshot.meetingId, reloadFinished])

  const begin = async () => {
    setFailure(null)
    setFinished(null)
    setTranscript(null)
    const now = new Date()
    const title = `${t('meetings.defaultTitle')} ${String(now.getHours()).padStart(2, '0')}:${String(
      now.getMinutes(),
    ).padStart(2, '0')}`
    const started = await recording.start({
      mode,
      inputDevice,
      outputDevice: mode === 'dual' ? outputDevice : '',
      title,
    })
    if (!started) return
  }

  const stop = async () => {
    const meeting = await recording.stop()
    if (meeting) setFinished({ meeting, activeJob: null, transcriptVersions: [] })
  }

  // The rolling transcript is what makes the card live: the host transcribes
  // the sealed part of the file every twenty seconds, and the page asks for
  // the lines while a recording runs.
  useEffect(() => {
    if (!host || !active) return
    let stopped = false
    const pull = async () => {
      try {
        const view = await meetingLiveTranscript()
        if (stopped) return
        setLive(view.lines)
        // The host knows when the pass is behind or stopped working; saying so is
        // better than a transcript that silently ends mid-sentence.
        setLiveNote(view.error ? errorText(t, view.error) : view.lagging ? t('meetings.liveLagging') : null)
      } catch {
        // A pass that fails is already reported by the host as a warning.
      }
    }
    void pull()
    const timer = window.setInterval(() => void pull(), 2000)
    return () => {
      stopped = true
      window.clearInterval(timer)
    }
  }, [active, host])

  // The meters run at animation rate while recording; the snapshot the whole
  // provider re-renders on is far too slow to drive the ring.
  useEffect(() => {
    if (!host || !recording.active) return
    let stopped = false
    const pull = async () => {
      try {
        const view = await meetingLevels()
        if (!stopped) level.current = Math.max(view.micLevel, view.systemLevel)
      } catch {
        // Losing the meter is not worth a message: the ring falls back to rest.
      }
    }
    void pull()
    const timer = window.setInterval(() => void pull(), 50)
    return () => {
      stopped = true
      window.clearInterval(timer)
    }
  }, [host, recording.active])

  // The rolling lines are what the user watches during the meeting; the final
  // pass replaces them the moment it lands.
  const shown: Array<{ atMs: number; text: string }> =
    transcript && transcript.segments.length > 0
      ? transcript.segments.map((segment) => ({ atMs: segment.startMs, text: segment.text }))
      : live

  const state = recording.snapshot.state
  return (
    <div className="mtg-page mtg-record">
      <header className="mtg-head">
        <div>
          <h1>{t('meetings.recordTitle')}</h1>
          <p className="mtg-sub">{t('meetings.recordIntro')}</p>
        </div>
        <div className="mtg-head-actions">
          <Link className="mtg-btn mtg-btn-quiet" to="/settings#meeting">
            <Icon name="settings" size={14} />
            {t('meetings.settingsLink')}
          </Link>
          <Link className="mtg-btn" to="/meetings/history">
            <Icon name="clock" size={14} />
            {t('meetings.history')}
            <Icon name="chevron" size={12} />
          </Link>
        </div>
      </header>

      {failure && (
        <p className="mtg-note mtg-note-error" role="alert">
          {errorText(t, failure)}
        </p>
      )}
      {recording.error && (
        <p className="mtg-note mtg-note-error" role="alert">
          {errorText(t, recording.error)}
        </p>
      )}

      <section className="mtg-stage-card" aria-labelledby="mtg-live-title">
        <header className="mtg-stage-head">
          <div>
            <h2 id="mtg-live-title">{t('meetings.transcript')}</h2>
          </div>
          {liveNote && (
            <p className="mtg-live-note" role="status">
              {liveNote}
            </p>
          )}
          <div className="mtg-stage-meta">
            <span className="mtg-stage-status" role="status">
              {active
                ? paused
                  ? t('meetings.state.paused')
                  : t('meetings.state.recording')
                : finished
                  ? t('meetings.job.running')
                  : t('meetings.tstate.idle')}
            </span>
            <span className="mtg-clock" aria-live="off">
              <Icon name="clock" size={14} />
              {formatDuration(active ? recording.snapshot.activeMs : (finished?.meeting.durationMs ?? 0))}
            </span>
          </div>
        </header>

        <div className="mtg-stage-body" tabIndex={0}>
          {shown.length > 0 ? (
            <ol className="mtg-segments">
              {shown.map((line, index) => (
                <li key={`${line.atMs}-${index}`}>
                  <div className="mtg-segment mtg-segment-static">
                    <span className="mtg-stamp">{formatStamp(line.atMs)}</span>
                    <span className="mtg-segment-text">
                      <TypedLine
                        text={line.text}
                        // Only the line that just arrived types itself: the rest
                        // were read already, and re-typing them on every poll
                        // would be a page that never settles.
                        animate={live.length === shown.length && index === shown.length - 1}
                      />
                    </span>
                  </div>
                </li>
              ))}
            </ol>
          ) : (
            <div className="mtg-stage-empty">
              <span className="mtg-empty-tile" aria-hidden="true">
                <Icon name="mic" size={22} />
              </span>
              <strong>
                {active
                  ? t('meetings.liveRecording')
                  : finished
                    ? t('meetings.liveTranscribing')
                    : t('meetings.liveIdle')}
              </strong>
              <p>
                {active || finished
                  ? t('meetings.livePending')
                  : t('meetings.transcriptEmptyInfo')}
              </p>
            </div>
          )}
        </div>

        {/* The console is the card's floor. Everything that shapes the capture
            lives in the orb's own popover, so the stage itself carries one
            button and the state it is in. */}
        <footer className="mtg-stage" data-state={state}>
          <div className="mtg-stage-left">
            <button
              type="button"
              className="mtg-text-btn"
              onClick={() => void showMeetingOverlay().catch(() => {})}
              disabled={!host}
            >
              <Icon name="external" size={14} />
              {t('meetings.desktopOverlay')}
            </button>
          </div>

          <div className="mtg-stage-center">
            <div className="mtg-orb">
              <StageWave level={level} active={active && !paused} />
              <button
                type="button"
                className="mtg-orb-gear"
                aria-label={t('meetings.audioSettings')}
                title={t('meetings.audioSettings')}
                aria-expanded={panel}
                onClick={() => setPanel((open) => !open)}
                data-open={panel}
              >
                <Icon name="settings" size={16} />
              </button>
              {panel && (
                <>
                  <button
                    type="button"
                    className="mtg-panel-scrim"
                    aria-label={t('meetings.closePanel')}
                    onClick={() => setPanel(false)}
                  />
                  <section className="mtg-audio-panel" aria-label={t('meetings.audioSettings')}>
                    <header>
                      <h3>{t('meetings.audioSettings')}</h3>
                      <span>{mode === 'dual' && canDual ? t('meetings.mode.dual') : t('meetings.mode.mic')}</span>
                    </header>

                    {canDual && (
                      <div className="mtg-panel-field">
                        <span id="mtg-mode-label">{t('meetings.mode')}</span>
                        <div className="mtg-seg" role="group" aria-labelledby="mtg-mode-label">
                          <button
                            type="button"
                            data-active={mode === 'dual'}
                            onClick={() => setMode('dual')}
                            disabled={active}
                            aria-pressed={mode === 'dual'}
                          >
                            {t('meetings.mode.dual')}
                          </button>
                          <button
                            type="button"
                            data-active={mode === 'mic'}
                            onClick={() => setMode('mic')}
                            disabled={active}
                            aria-pressed={mode === 'mic'}
                          >
                            {t('meetings.mode.mic')}
                          </button>
                        </div>
                      </div>
                    )}

                    <label className="mtg-panel-field" htmlFor="mtg-input">
                      <span>{t('meetings.input')}</span>
                      <div className="mtg-chip-select">
                        <Icon name="mic" size={13} />
                        <select
                          id="mtg-input"
                          value={inputDevice}
                          onChange={(event) => setInputDevice(event.target.value)}
                          disabled={active}
                        >
                          <option value="">{t('meetings.deviceDefault')}</option>
                          {inputs.map((device) => (
                            <option key={device.id} value={device.id}>
                              {device.name}
                            </option>
                          ))}
                        </select>
                        <Icon name="chevron" size={11} />
                      </div>
                    </label>

                    {canDual && mode === 'dual' && (
                      <label className="mtg-panel-field" htmlFor="mtg-output">
                        <span>{t('meetings.output')}</span>
                        <div className="mtg-chip-select">
                          <Icon name="globe" size={13} />
                          <select
                            id="mtg-output"
                            value={outputDevice}
                            onChange={(event) => setOutputDevice(event.target.value)}
                            disabled={active}
                          >
                            <option value="">{t('meetings.deviceDefault')}</option>
                            {outputs.map((device) => (
                              <option key={device.id} value={device.id}>
                                {device.name}
                              </option>
                            ))}
                          </select>
                          <Icon name="chevron" size={11} />
                        </div>
                      </label>
                    )}

                    <div className="mtg-panel-meta">
                      <span>{t('meetings.language')}</span>
                      <span>{language?.effective ?? 'auto'}</span>
                    </div>
                  </section>
                </>
              )}

              {active ? (
                <button
                  type="button"
                  className="mtg-orb-btn"
                  data-state={paused ? 'paused' : 'recording'}
                  onClick={() => void (paused ? recording.resume() : recording.pause())}
                  disabled={recording.busy}
                  aria-label={paused ? t('meetings.resume') : t('meetings.pause')}
                >
                  <Icon name={paused ? 'play' : 'pause'} size={18} />
                </button>
              ) : (
                <button
                  type="button"
                  className="mtg-orb-btn"
                  data-state="idle"
                  onClick={() => void begin()}
                  disabled={!host || recording.busy}
                  aria-label={t('meetings.start')}
                >
                  <span className="mtg-orb-dot" aria-hidden="true" />
                </button>
              )}
            </div>

            <span className="mtg-stage-label">
              {active ? (paused ? t('meetings.resume') : t('meetings.pause')) : t('meetings.start')}
            </span>
            <span className="mtg-stage-state">
              <i aria-hidden="true" />
              {active
                ? paused
                  ? t('meetings.state.paused')
                  : t('meetings.state.recording')
                : t('meetings.state.idle')}
            </span>
          </div>

          <div className="mtg-stage-actions">
            {active ? (
              <button
                type="button"
                className="mtg-btn mtg-btn-danger mtg-btn-pill"
                onClick={() => void stop()}
                disabled={recording.busy}
              >
                <Icon name="stop" size={14} />
                {t('meetings.stopSave')}
              </button>
            ) : null}
          </div>
        </footer>
      </section>

      <p className="mtg-footnote">
        <Icon name="shield" size={15} />
        {t('meetings.consentNote')}
      </p>
    </div>
  )
}

/** A line of live transcript, written out as it arrives.
 *
 *  The pass hands back a whole sentence at once, so without this the text pops in
 *  and the eye has to find its place again. Typing it at reading speed, with a
 *  gradient that runs from the accent colour to the normal ink, gives the line an
 *  arrival. `prefers-reduced-motion` gets the text immediately. */
function TypedLine({ text, animate }: { text: string; animate: boolean }) {
  const reduced = window.matchMedia?.('(prefers-reduced-motion: reduce)').matches ?? false
  const [shown, setShown] = useState(animate && !reduced ? 0 : text.length)

  useEffect(() => {
    if (!animate || reduced) {
      setShown(text.length)
      return
    }
    setShown(0)
    let index = 0
    // About 22 steps whatever the length: long sentences must not take longer
    // than short ones to appear.
    const step = Math.max(1, Math.ceil(text.length / 22))
    const timer = window.setInterval(() => {
      index = Math.min(text.length, index + step)
      setShown(index)
      if (index >= text.length) window.clearInterval(timer)
    }, 30)
    return () => window.clearInterval(timer)
  }, [animate, reduced, text])

  return (
    <>
      <span className={shown < text.length ? 'is-typing' : undefined}>{text.slice(0, shown)}</span>
      {shown < text.length && <i className="mtg-caret" aria-hidden="true" />}
    </>
  )
}

/** The ring of bars around the record button.
 *
 *  One bar per nine degrees, taller and more opaque the louder the microphone
 *  is — a level meter, not an animation to look at. It is driven outside React
 *  because it repaints every frame, and a re-render per frame would cost more
 *  than the drawing. Attack is instant and release is slow, which is what makes
 *  speech read as speech rather than as flicker. */
const WAVE_BARS = 40

function StageWave({ level, active }: { level: MutableRefObject<number>; active: boolean }) {
  const host = useRef<HTMLDivElement | null>(null)
  const peak = useRef(0)

  useEffect(() => {
    const bars = host.current?.children
    if (!bars || bars.length === 0) return
    const reduced = window.matchMedia?.('(prefers-reduced-motion: reduce)').matches ?? false
    let frame = 0
    const draw = (now: number) => {
      const target = active && !reduced ? Math.min(1, level.current * 1.6) : 0
      peak.current = target > peak.current ? target : peak.current * 0.9
      const value = peak.current
      for (let index = 0; index < bars.length; index += 1) {
        const angle = (index * Math.PI * 2) / bars.length
        const ripple = 0.18 + 0.82 * Math.sin(angle * 3 + now / 260) ** 2
        const bar = bars[index] as HTMLElement
        bar.style.setProperty('--bar', (0.16 + 0.84 * value * ripple).toFixed(3))
        bar.style.setProperty('--bar-opacity', (0.48 + 0.52 * value * ripple).toFixed(3))
      }
      frame = requestAnimationFrame(draw)
    }
    frame = requestAnimationFrame(draw)
    return () => cancelAnimationFrame(frame)
  }, [active])

  return (
    <div className="mtg-wave" ref={host} aria-hidden="true">
      {Array.from({ length: WAVE_BARS }, (_, index) => (
        <i key={index} style={{ '--angle': `${(index * 360) / WAVE_BARS}deg` } as CSSProperties} />
      ))}
    </div>
  )
}
