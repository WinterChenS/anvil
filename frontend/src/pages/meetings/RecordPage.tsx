// The recording screen: the moment of capture, not the archive.
//
// Structure follows the design: a heading with a way into the history, a card
// that holds the transcript for the recording in progress (or the one just
// finished), and the recording console across the bottom — device, language,
// mode on the left, the one big button in the middle, the actions on the right.
//
// The card follows the host's rolling live transcript while a recording runs;
// unconfirmed `partial` text is shown as a temporary last line (never added to
// the committed lines), and the finished transcript replaces the live view once
// the host publishes it.

import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type CSSProperties,
  type MutableRefObject,
} from 'react'
import { Link, useNavigate } from 'react-router-dom'
import { useI18n } from '../../i18n/LanguageProvider'
import type { MessageKey } from '../../i18n/catalogue'
import Icon from '../../shell/Icon'
import {
  errorCode,
  formatDuration,
  renameMeeting,
  formatStamp,
  hasMeetingHost,
  languageSetting,
  meetingCapabilities,
  meetingDevices,
  meetingPermission,
  openMicrophoneSettings,
  requestMeetingPermission,
  meetingDetail,
  meetingMarkDeletion,
  meetingLevels,
  setSummaryRequested,
  meetingLiveTranscript,
  meetingTranscript,
  type AudioDeviceInfo,
  type LanguageSetting,
  type LiveLine,
  type MeetingDetail,
  type MicrophonePermission,
  type TranscriptView,
} from '../../meetings/client'
import { useRecording } from '../../meetings/RecordingProvider'
import { errorText } from './MeetingsPage'
import './meetings.css'

/** Time of day, to the second: what the header shows while a meeting runs. */
function clockOf(epochMs: number): string {
  const at = new Date(epochMs)
  const pad = (value: number) => String(value).padStart(2, '0')
  return `${pad(at.getHours())}:${pad(at.getMinutes())}:${pad(at.getSeconds())}`
}

/** Which source a recording takes. */
type Mode = 'dual' | 'mic'

/** How a level reading is described. `none` is not silence: no number arrived
 *  at all, and reading the two as the same thing is how a working recording
 *  came to be labelled quiet. */
export type SignalState = 'none' | 'quiet' | 'live'

const SIGNAL_KEYS: Record<SignalState, MessageKey> = {
  none: 'meetings.signal.none',
  quiet: 'meetings.signal.quiet',
  live: 'meetings.signal.live',
}

/** The level that fills a bar, in RMS.
 *
 *  Calibrated against an authorised test take: a speaking voice through the
 *  machine microphone measured about 0.0385 RMS, and on a linear scale that is
 *  a bar that does not visibly move — which is how a recording that was working
 *  came to read as silence. The square root of the ratio puts 0.0385 at about
 *  half the bar and a voice close to the microphone near the top. This maps a
 *  level for display; it draws no waveform and touches no recording gain. */
export const SIGNAL_FULL_SCALE = 0.15

/** Below this a channel is digitally silent, not merely quiet. */
export const SIGNAL_QUIET = 0.002

export function signalScale(value: number | null): number {
  if (value === null || !Number.isFinite(value) || value <= 0) return 0
  return Math.min(1, Math.sqrt(value / SIGNAL_FULL_SCALE))
}

export function signalOf(value: number | null): SignalState {
  if (value === null || !Number.isFinite(value)) return 'none'
  return value <= SIGNAL_QUIET ? 'quiet' : 'live'
}

/** Paint one bar from a reading, outside React: this runs twenty times a second
 *  and a render per sample would cost more than the pixel it moves. */
function paintBar(bar: HTMLElement | null, value: number | null) {
  bar?.style.setProperty('--level', signalScale(value).toFixed(3))
}

export default function RecordPage() {
  const { t } = useI18n()
  const host = hasMeetingHost()
  const navigate = useNavigate()
  const recording = useRecording()

  const [mode, setMode] = useState<Mode>('dual')
  const [inputs, setInputs] = useState<AudioDeviceInfo[]>([])
  const [outputs, setOutputs] = useState<AudioDeviceInfo[]>([])
  const [inputDevice, setInputDevice] = useState('')
  const [outputDevice, setOutputDevice] = useState('')
  const [canDual, setCanDual] = useState(false)
  const [platform, setPlatform] = useState('')
  /** What the system says about the microphone. `null` means the host has not
   *  answered yet, which is not the same as a refusal. */
  const [microphone, setMicrophone] = useState<MicrophonePermission | null>(null)
  const [language, setLanguage] = useState<LanguageSetting | null>(null)
  const [failure, setFailure] = useState<string | null>(null)
  const [finished, setFinished] = useState<MeetingDetail | null>(null)
  const [transcript, setTranscript] = useState<TranscriptView | null>(null)
  const [panel, setPanel] = useState(false)
  /** When the audio panel opened, so its own click cannot close it. */
  const panelOpenedAt = useRef(0)
  const [live, setLive] = useState<LiveLine[]>([])
  /** Unconfirmed text from the live pass; replaced on each poll, not history. */
  const [livePartial, setLivePartial] = useState('')
  const liveBodyRef = useRef<HTMLDivElement | null>(null)
  /** Whether the reader is at the bottom of the transcript. */
  const followLive = useRef(true)

  // A transcript that grows must not scroll away from the reader: new lines push
  // the list down, and the view stays where it was — which is exactly where the
  // old lines were, so the new ones land off-screen. Follow the bottom unless the
  // reader scrolled up to read something.
  useEffect(() => {
    const body = liveBodyRef.current
    if (!body) return
    body.onscroll = () => {
      const atBottom = body.scrollHeight - body.scrollTop - body.clientHeight < 48
      followLive.current = atBottom
    }
    return () => {
      body.onscroll = null
    }
  }, [])

  useEffect(() => {
    const body = liveBodyRef.current
    if (!body || !followLive.current) return
    body.scrollTop = body.scrollHeight
  }, [live.length, livePartial])
  const [liveNote, setLiveNote] = useState<string | null>(null)
  const [askSummary, setAskSummary] = useState(false)
  // A step that failed after the recording itself was safe: renaming it, or
  // asking for the notes. Said on its own line, so it cannot read as "the audio
  // was lost".
  const [notice, setNotice] = useState<string | null>(null)
  /** The last reading from `meetingLevels`, per channel, and whether there was
   *  one. The bars are painted from this ref; only the words re-render. */
  const levels = useRef<{ mic: number | null; system: number | null }>({ mic: null, system: null })
  const micBar = useRef<HTMLElement | null>(null)
  const systemBar = useRef<HTMLElement | null>(null)
  const [signal, setSignal] = useState<{ mic: SignalState; system: SignalState }>({
    mic: 'none',
    system: 'none',
  })
  /** Guards the stop request itself: a second press while the first is in
   *  flight would ask the host to close a recording it already closed. */
  const stopping = useRef(false)
  // Wall clock for the header: the reader wants to know what time it is, not how
  // long the counter has been running. Elapsed time still drives everything
  // else, and the transcript keeps its own timestamps.
  const [startedAt, setStartedAt] = useState<number | null>(null)
  const [saveTitle, setSaveTitle] = useState('')
  // Set once the reader asked for notes at the end of the meeting; the handoff
  // happens when the transcript lands, which is long after this page's stop.
  // Lines the reader struck out while the meeting runs. The transcript that
  // counts is written afterwards, so the mark is recorded as a time range and
  // shown here as a struck-through line until the final pass drops it.
  const [struck, setStruck] = useState<Set<string>>(new Set())
  const [pendingLiveDelete, setPendingLiveDelete] = useState<
    { atMs: number; text: string; startMs: number; endMs: number; removed?: string } | null
  >(null)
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

  /**
   * Ask the system about the microphone, and ask for it if it has never been
   * asked.
   *
   * The prompt used to wait until somebody pressed record: on macOS the capture
   * does not fail without permission, it records silence, so the first take came
   * back empty and the permission request arrived too late to help. Here it
   * happens when the screen opens, which is when the reader is looking for the
   * microphone anyway.
   */
  const checkMicrophone = useCallback(async (ask: boolean) => {
    try {
      const state = ask ? await requestMeetingPermission() : await meetingPermission()
      // `null` is a host that does not know the command: leave the page quiet
      // rather than claiming a denial that nobody reported.
      setMicrophone(state)
      return state
    } catch {
      setMicrophone(null)
      return null
    }
  }, [])

  useEffect(() => {
    if (!host) return
    void meetingCapabilities()
      .then((caps) => {
        setCanDual(caps.canCaptureSystem)
        setPlatform(caps.platform)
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
    // Once, on open: ask only when the answer is "never asked". A recorded
    // denial is not worth a second dialog, and macOS ignores the call anyway.
    void meetingPermission()
      .then((state) => {
        setMicrophone(state)
        if (state === 'not_determined') void checkMicrophone(true)
      })
      .catch(() => setMicrophone(null))
  }, [checkMicrophone, host])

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

  // The rolling transcript is what makes the card live: the host transcribes
  // the sealed part of the file as it goes, and the page asks for the lines.
  useEffect(() => {
    if (!host || !active) return
    let stopped = false
    const pull = async () => {
      try {
        const view = await meetingLiveTranscript()
        if (stopped) return
        setLive(view.lines)
        setLivePartial(typeof view.partial === 'string' ? view.partial : '')
        setLiveNote(
          view.error ? errorText(t, view.error) : view.lagging ? t('meetings.liveLagging') : null,
        )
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
  }, [active, host, t])

  useEffect(() => {
    if (!active) setLivePartial('')
  }, [active])

  // The meters run at animation rate while recording; the snapshot the whole
  // provider re-renders on is far too slow to drive them. One sampler feeds the
  // ring and both bars: one reading, so the two channels can be compared without
  // a second timer, and neither is invented when the host says nothing.
  useEffect(() => {
    if (!host || !recording.active || paused) return
    let stopped = false
    const paint = () => {
      const reading = levels.current
      level.current = Math.max(reading.mic ?? 0, reading.system ?? 0)
      paintBar(micBar.current, reading.mic)
      paintBar(systemBar.current, reading.system)
    }
    const pull = async () => {
      try {
        const view = await meetingLevels()
        if (stopped) return
        levels.current = { mic: view.micLevel, system: view.systemLevel }
        paint()
        // Only the words re-render, and only when the class changes: a bar at
        // 0.4 and one at 0.5 are the same sentence.
        setSignal((previous) => {
          const next = { mic: signalOf(view.micLevel), system: signalOf(view.systemLevel) }
          return previous.mic === next.mic && previous.system === next.system ? previous : next
        })
      } catch {
        if (stopped) return
        // Losing the meter is not worth a message, but a reading that never
        // arrived is not silence either.
        levels.current = { mic: null, system: null }
        paint()
        setSignal((previous) =>
          previous.mic === 'none' && previous.system === 'none'
            ? previous
            : { mic: 'none', system: 'none' },
        )
      }
    }
    void pull()
    const timer = window.setInterval(() => void pull(), 50)
    return () => {
      stopped = true
      window.clearInterval(timer)
      // Stopped, paused or moved to another meeting: the old level is not a
      // level of anything that is being captured now.
      levels.current = { mic: null, system: null }
      level.current = 0
      paintBar(micBar.current, null)
      paintBar(systemBar.current, null)
      setSignal((previous) =>
        previous.mic === 'none' && previous.system === 'none'
          ? previous
          : { mic: 'none', system: 'none' },
      )
    }
  }, [host, paused, recording.active])

  const begin = async () => {
    setFailure(null)
    setStartedAt(Date.now())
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

  /** How much of the meeting a live line probably covers.
   *
   *  The live pass does not say; the estimate is what marks the audio, and the
   *  final pass trims the text by the same proportion, so a slightly long range
   *  costs a few characters rather than the line. */
  const liveSpan = (line: { text: string }) => Math.max(2_000, line.text.length * 260)

  const markLiveDelete = async () => {
    const target = pendingLiveDelete
    setPendingLiveDelete(null)
    if (!target) return
    const meetingId = recording.snapshot.meetingId
    if (!meetingId) return
    setStruck((previous) => new Set(previous).add(`${target.atMs}`))
    await meetingMarkDeletion(meetingId, target.startMs, target.endMs).catch(() => {})
  }

  // Stopping asks one question first: a summary is a separate job on the same
  // machine, and it should be the reader's choice rather than a surprise. The
  // stop itself is sent once, after the choice.
  const stop = async (summary: boolean) => {
    if (stopping.current) return
    stopping.current = true
    setAskSummary(false)
    setNotice(null)
    try {
      const meeting = await recording.stop()
      if (!meeting) return
      setFinished({ meeting, activeJob: null, transcriptVersions: [] })
      // A name is optional. A blank field stays blank so the host treats the
      // meeting as unnamed in every UI language and can adopt the notes title.
      const title = saveTitle.trim()
      if (title !== meeting.title) {
        try {
          await renameMeeting(meeting.id, title)
          setFinished({ meeting: { ...meeting, title }, activeJob: null, transcriptVersions: [] })
        } catch {
          // The audio is sealed and safe either way: only the name did not take,
          // and the page says so instead of leaving the old name unexplained.
          setNotice(t('meetings.renameFailed'))
        }
      }
      if (summary) {
        // Stored on the host: the supervisor reads it when the transcript lands,
        // which may be after this window is gone.
        try {
          await setSummaryRequested(meeting.id, true)
          // The meeting page is where the transcript and the notes appear.
          navigate(`/meetings/${meeting.id}`)
        } catch {
          // Saved, but no notes were queued. Staying here keeps the reason on
          // screen; leaving would drop it with the page.
          setNotice(t('meetings.summaryFailed'))
        }
      }
    } finally {
      stopping.current = false
    }
  }

  // The notes are the host's job, not this page's: a supervisor claims the
  // promise as soon as the transcript exists, whether or not anything is open.
  // The page only has to record the choice and show the meeting.
  /** The moment a transcript position happened, for the row's own stamp. */
  const baseAt = startedAt ?? (finished ? Date.parse(finished.meeting.createdAt) : null)

  const shown: Array<{ atMs: number; text: string }> =
    transcript && transcript.segments.length > 0
      ? transcript.segments.map((segment) => ({ atMs: segment.startMs, text: segment.text }))
      : live
  const partialText = active ? livePartial.trim() : ''

  const state = recording.snapshot.state
  // Nothing has been captured yet. Standby is the one screen where the card
  // used to say the same nothing three times — a status chip, a zero clock and
  // an empty-state block — so the header keeps quiet and the empty state says
  // the only useful thing.
  const standby = !active && !ended && !finished
  // What is being captured now is the host's answer, not the picker's: the mode
  // that counts is the one recorded on the snapshot while a recording runs.
  const dual = canDual && (active ? recording.snapshot.mode === 'dual' : mode === 'dual')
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

      {/* The permission gate, said before anything is recorded. A denial used
          to surface only after pressing record, as an empty take; here it is a
          standing line with the two things that can change it. */}
      {microphone !== null && microphone !== 'authorized' && microphone !== 'not_determined' && (
        <div className="mtg-note mtg-note-error mtg-permission" role="alert">
          <p>
            {t(
              microphone === 'denied'
                ? 'meetings.permission.denied'
                : microphone === 'restricted'
                  ? 'meetings.permission.restricted'
                  : 'meetings.permission.unavailable',
            )}
          </p>
          <div className="mtg-permission-actions">
            {platform === 'macos' && microphone !== 'unavailable' && (
              <button
                type="button"
                className="mtg-btn"
                onClick={() => {
                  void openMicrophoneSettings().catch(() => setNotice(t('meetings.error.internal')))
                }}
              >
                <Icon name="settings" size={14} />
                {t('meetings.permission.open')}
              </button>
            )}
            <button
              type="button"
              className="mtg-btn mtg-btn-quiet"
              onClick={() => {
                void checkMicrophone(true)
              }}
            >
              {t('meetings.permission.retry')}
            </button>
          </div>
        </div>
      )}

      <section className="mtg-stage-card" aria-labelledby="mtg-live-title">
        {/* Header and the "lagging" note travel together: the card is a grid of
            three rows, and a fourth child would land in an implicit row — the
            body would shrink to its content and jump on every new line. */}
        <div className="mtg-stage-top">
        <header className="mtg-stage-head">
          <div>
            <h2 id="mtg-live-title">{t('meetings.transcript')}</h2>
          </div>
          {!standby && (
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
              {/* The meeting's own clock, from zero: how far into the recording
                  this is. The time of day belongs on the lines, where a reader
                  wants to know when something was said. */}
              <span className="mtg-clock" aria-live="off">
                <Icon name="clock" size={14} />
                {formatDuration(active ? recording.snapshot.activeMs : (finished?.meeting.durationMs ?? 0))}
              </span>
            </div>
          )}
        </header>
        {/* The lagging note has a slot of its own, filled or not: a paragraph
            that appears mid-recording would push the transcript down and move
            the line the reader was on. */}
        {active && (
          <p className="mtg-live-note" role="status" data-empty={liveNote ? 'false' : 'true'}>
            {liveNote}
          </p>
        )}
        </div>

        <div className="mtg-stage-body" tabIndex={0} ref={liveBodyRef}>
          {shown.length > 0 || partialText ? (
            <ol className="mtg-segments">
              {shown.map((line, index) => (
                <li key={`${line.atMs}-${index}`} className="mtg-segment-row">
                  <div
                    className="mtg-segment mtg-segment-static"
                    onMouseUp={(event) => {
                      if (!live.length) return
                      const selection = window.getSelection()
                      const picked = selection?.toString().trim() ?? ''
                      if (!picked) return
                      const node = event.currentTarget.querySelector('.mtg-segment-text')
                      if (!node || !selection?.anchorNode || !node.contains(selection.anchorNode)) return
                      const span = liveSpan(line)
                      const chars = line.text.length || 1
                      const from = line.text.indexOf(picked)
                      const start = line.atMs + Math.round((span * Math.max(0, from)) / chars)
                      const end = start + Math.round((span * picked.length) / chars)
                      setPendingLiveDelete({ atMs: line.atMs, text: line.text, startMs: start, endMs: end, removed: picked })
                      selection?.removeAllRanges()
                    }}
                  >
                    <span className="mtg-stamp">
                      {baseAt && Number.isFinite(baseAt) ? clockOf(baseAt + line.atMs) : formatStamp(line.atMs)}
                    </span>
                    <span
                      className={`mtg-segment-text${struck.has(`${line.atMs}`) ? ' is-struck' : ''}`}
                    >
                      {/* One piece, at once. The live pass hands back a whole
                          sentence, and writing it out changed the text node on
                          every step: a sentence being selected lost the
                          selection, and the reader waited for the end of a line
                          that had already arrived. */}
                      {line.text}
                    </span>
                  </div>
                  {live.length > 0 && (
                    <button
                      type="button"
                      className="mtg-row-delete"
                      onClick={() =>
                        setPendingLiveDelete({
                          atMs: line.atMs,
                          text: line.text,
                          startMs: line.atMs,
                          endMs: line.atMs + liveSpan(line),
                        })
                      }
                      aria-label={t('meetings.deleteLine')}
                      title={t('meetings.deleteLine')}
                    >
                      <Icon name="trash" size={13} />
                    </button>
                  )}
                </li>
              ))}
              {partialText ? (
                <li className="mtg-segment-row mtg-segment-row-partial">
                  <div
                    className="mtg-segment mtg-segment-static mtg-segment-partial"
                    data-testid="mtg-live-partial"
                    aria-live="polite"
                  >
                    <span className="mtg-stamp" aria-hidden="true" />
                    <span className="mtg-segment-text">
                      <span className="mtg-partial-tag">{t('meetings.livePartial')}</span>
                      {partialText}
                    </span>
                  </div>
                </li>
              ) : null}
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
                  : t('meetings.liveIdleInfo')}
              </p>
            </div>
          )}
        </div>

        {/* The console is the card's floor. Everything that shapes the capture
            lives in the orb's own popover, so the stage itself carries one
            button and the state it is in. */}
        <footer className="mtg-stage" data-state={state}>
          {/* Two channels, two bars, one sampler: only a dual recording has two
              sources whose levels can be told apart, and only then is a single
              mixed meter misleading. */}
          {dual && active && !paused && (
            <div className="mtg-meters" data-testid="mtg-meters" aria-hidden="true">
              <div className="mtg-meter" data-channel="mic" data-signal={signal.mic}>
                <span className="mtg-meter-name">{t('meetings.meter.mic')}</span>
                <span className="mtg-meter-track">
                  <i ref={micBar} />
                </span>
                <span className="mtg-meter-word">{t(SIGNAL_KEYS[signal.mic])}</span>
              </div>
              <div className="mtg-meter" data-channel="system" data-signal={signal.system}>
                <span className="mtg-meter-name">{t('meetings.meter.system')}</span>
                <span className="mtg-meter-track">
                  <i ref={systemBar} />
                </span>
                <span className="mtg-meter-word">{t(SIGNAL_KEYS[signal.system])}</span>
              </div>
            </div>
          )}
          <div className="mtg-stage-center">
            <div className="mtg-orb">
              <StageWave level={level} active={active && !paused} />
              {/* The gear is the only way into the audio settings: the console
                  carries the one button that starts or stops the capture, and
                  nothing else that merely repeats what the panel says. */}
              <button
                type="button"
                className="mtg-orb-gear"
                aria-label={t('meetings.audioSettings')}
                title={t('meetings.audioSettings')}
                aria-expanded={panel}
                onClick={() => {
                  panelOpenedAt.current = Date.now()
                  setPanel((open) => !open)
                }}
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
                    onClick={() => {
                      // The scrim is mounted by the same click that opened the
                      // panel; without this the two cancel out and the button
                      // appears dead.
                      if (Date.now() - panelOpenedAt.current < 250) return
                      setPanel(false)
                    }}
                  />
                  <section className="mtg-audio-panel" aria-label={t('meetings.audioSettings')}>
                    <header>
                      <h3>{t('meetings.audioSettings')}</h3>
                      <span>{dual ? t('meetings.mode.dual') : t('meetings.mode.mic')}</span>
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

              {active && (
                <button
                  type="button"
                  className="mtg-orb-stop"
                  onClick={() => setAskSummary(true)}
                  disabled={recording.busy}
                  // The name has to start with the word on screen, and it cannot
                  // be the same name as the dialog's answer: two buttons called
                  // "结束并保存" left the accessibility tree with two identical
                  // targets and no way to tell which one saves.
                  aria-label={t('meetings.stopRecording')}
                  title={t('meetings.stopHint')}
                >
                  <span className="mtg-stop-square" aria-hidden="true" />
                </button>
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
                  // The circle alone: the word that used to sit under it said
                  // nothing the button's own name does not, and the gear beside
                  // it is the only setting the standby screen carries.
                  aria-label={t('meetings.start')}
                >
                  <span className="mtg-orb-dot" aria-hidden="true" />
                </button>
              )}
            </div>


          </div>

        </footer>
      </section>

      {pendingLiveDelete && (
        <div className="mtg-backdrop">
          <div className="mtg-dialog" role="dialog" aria-modal="true" aria-labelledby="mtg-live-delete-title">
            <h2 id="mtg-live-delete-title" className="mtg-dialog-head">
              {t('meetings.deleteConfirmTitle')}
            </h2>
            <p className="mtg-dialog-body">
              {pendingLiveDelete.removed
                ? t('meetings.deleteConfirmSelection', { text: pendingLiveDelete.removed })
                : t('meetings.deleteConfirmLine')}
            </p>
            <p className="mtg-dialog-body mtg-dialog-quote">{pendingLiveDelete.removed ?? pendingLiveDelete.text}</p>
            <div className="mtg-dialog-actions">
              <button type="button" className="mtg-btn" onClick={() => setPendingLiveDelete(null)} autoFocus>
                {t('meetings.cancel')}
              </button>
              <button type="button" className="mtg-btn mtg-btn-danger" onClick={() => void markLiveDelete()}>
                {t('meetings.delete')}
              </button>
            </div>
          </div>
        </div>
      )}

      {askSummary && (
        <div className="mtg-backdrop">
          <div
            className="mtg-dialog"
            role="dialog"
            aria-modal="true"
            aria-labelledby="mtg-summary-title"
            aria-describedby="mtg-summary-body"
          >
            <h2 id="mtg-summary-title" className="mtg-dialog-head">
              {t('meetings.summary.title')}
            </h2>
            <p id="mtg-summary-body" className="mtg-dialog-body">
              {t('meetings.summary.body')}
            </p>
            {/* What the recorder is doing right now: the two ways of ending are
                the same dialog, and "still recording" or "paused" is the fact
                that decides whether anything is still being captured. */}
            <p className="mtg-dialog-state" data-state={paused ? 'paused' : 'recording'} role="status">
              <span className={paused ? 'mtg-dot mtg-dot-paused' : 'mtg-dot'} aria-hidden="true" />
              {paused ? t('meetings.summary.statePaused') : t('meetings.summary.stateRecording')}
            </p>
            <label className="mtg-dialog-field" htmlFor="mtg-save-title">
              <span>{t('meetings.summary.name')}</span>
              <input
                id="mtg-save-title"
                type="text"
                value={saveTitle}
                onChange={(event) => setSaveTitle(event.target.value)}
                placeholder={t('meetings.summary.namePlaceholder')}
                maxLength={80}
                // The name is what this dialog is for; focusing it keeps the
                // focus ring off the buttons, where it read as a second border.
                autoFocus
              />
            </label>
            <div className="mtg-dialog-actions">
              {/* Stopping is one host command: the busy flag closes the window
                  between the press and the answer, so a second press cannot
                  send a second stop. */}
              <button
                type="button"
                className="mtg-btn"
                onClick={() => void stop(false)}
                disabled={recording.busy}
              >
                {t('meetings.summary.skip')}
              </button>
              <button
                type="button"
                className="mtg-btn mtg-btn-primary"
                onClick={() => void stop(true)}
                disabled={recording.busy}
              >
                {t('meetings.summary.confirm')}
              </button>
            </div>
          </div>
        </div>
      )}

      {notice && (
        <p className="mtg-note mtg-note-warn" role="status">
          {notice}
        </p>
      )}

      <p className="mtg-footnote">
        <Icon name="shield" size={15} />
        {t('meetings.consentNote')}
      </p>
    </div>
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
