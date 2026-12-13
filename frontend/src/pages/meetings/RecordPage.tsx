// The recording screen: three states of one window.
//
// **Ready** — the choices that shape the capture, in one 480px column: mode,
// devices, the button, import and the consent line. Nothing ticks and no empty
// transcript frame is drawn, because nothing is happening yet.
//
// **Recording** — the transcript on its own timeline, with the sources and the
// controls fixed along the bottom. The meters read the host's two channels
// separately from a single sample, so "one person talking in a quiet room" and
// "two people talking" do not look the same.
//
// **Paused** — the same window, saying so: the clock stops advancing, the meters
// rest, the one round button offers to continue, and the stop button keeps its
// own words.
//
// When the file is sealed the console goes away. The page is then only the
// confirmation card — the recording is over, so a strip of live controls would
// be a promise the page cannot keep.

import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { Link, useNavigate } from 'react-router-dom'
import { useI18n } from '../../i18n/LanguageProvider'
import Icon from '../../shell/Icon'
import {
  errorCode,
  formatDuration,
  renameMeeting,
  formatStamp,
  hasMeetingHost,
  languageSetting,
  meetingArtifacts,
  meetingCapabilities,
  meetingDevices,
  meetingDetail,
  meetingMarkDeletion,
  meetingLevels,
  summaryRequested,
  setSummaryRequested,
  meetingLiveTranscript,
  meetingTranscript,
  type AudioDeviceInfo,
  type LanguageSetting,
  type LiveLine,
  type Meeting,
  type MeetingDetail,
  type TranscriptView,
} from '../../meetings/client'
import { useElapsedMs, useRecording } from '../../meetings/RecordingProvider'
import { errorText, formatWhen, useMeetingImport } from './MeetingsPage'
import './meetings.css'

/** Time of day, to the second: what a transcript row is stamped with. */
function clockOf(epochMs: number): string {
  const at = new Date(epochMs)
  const pad = (value: number) => String(value).padStart(2, '0')
  return `${pad(at.getHours())}:${pad(at.getMinutes())}:${pad(at.getSeconds())}`
}

/** The placeholder a blank name becomes, so the agent knows to choose one. */
const UNTITLED = '未命名'

/** Which source a recording takes. */
type Mode = 'dual' | 'mic'

/** How often the two meters ask the host. Animation-rate polling, both sources
 *  in one answer, so the bars move with speech instead of stepping every
 *  second with the recording snapshot. */
const LEVELS_POLL_MS = 50

/** Below this a source is silence rather than a quiet room's noise floor. */
const QUIET_LEVEL = 0.02

/** How close to the bottom still counts as "reading the newest line". */
const LIVE_EDGE_PX = 48

/** A level as the host reports it: a number in 0..1, whatever arrived. */
export function levelValue(raw: number): number {
  if (!Number.isFinite(raw)) return 0
  return Math.min(1, Math.max(0, raw))
}

/** A level as a meter shows it: whole percent, because the bar is not a gauge. */
export function levelPercent(raw: number): number {
  return Math.round(levelValue(raw) * 100)
}

/** Whether the reading is silence rather than a low level. */
export function isQuiet(raw: number): boolean {
  return levelValue(raw) < QUIET_LEVEL
}

/**
 * The transcript in the order it was spoken.
 *
 * The rolling pass publishes in chunks that can arrive out of order — a slow
 * pass hands back a sentence it finished after a later one — so a fragment is
 * placed by the moment it covers, not by when it turned up. Two answers that
 * name the same moment are one line: the poll can replay a line it already
 * delivered.
 */
export function orderLines<T extends { atMs: number }>(lines: T[]): T[] {
  const seen = new Set<number>()
  const ordered: T[] = []
  for (const line of [...lines].sort((a, b) => a.atMs - b.atMs)) {
    if (seen.has(line.atMs)) continue
    seen.add(line.atMs)
    ordered.push(line)
  }
  return ordered
}

/** Whether the scroll box is close enough to its end to keep following it. */
export function atLiveEdge(scrollHeight: number, scrollTop: number, clientHeight: number): boolean {
  return scrollHeight - scrollTop - clientHeight < LIVE_EDGE_PX
}

/** Whether the reader has text selected inside `node`.
 *
 *  A selection is a reading position: the page must not scroll away from the
 *  sentence someone is about to copy. */
export function selectionWithin(node: Node | null): boolean {
  if (!node) return false
  const selection = window.getSelection()
  if (!selection || selection.isCollapsed || selection.rangeCount === 0) return false
  const range = selection.getRangeAt(0)
  return node.contains(range.startContainer) || node.contains(range.endContainer)
}

export default function RecordPage() {
  const { t } = useI18n()
  const host = hasMeetingHost()
  const recording = useRecording()
  const navigate = useNavigate()
  const elapsed = useElapsedMs(recording.snapshot)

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
  const [live, setLive] = useState<LiveLine[]>([])
  const liveBodyRef = useRef<HTMLDivElement | null>(null)
  /** Whether the reader is at the bottom of the transcript. */
  const followLive = useRef(true)
  const [atLatest, setAtLatest] = useState(true)
  const [liveNote, setLiveNote] = useState<string | null>(null)
  // Elapsed time still drives everything else, and the transcript keeps its own
  // timestamps; `startedAt` is what turns a relative offset into a clock time.
  const [startedAt, setStartedAt] = useState<number | null>(null)
  // Ending is one press: the stop goes to the host immediately and nothing is
  // asked on the way. What is still a choice afterwards — the name, the notes —
  // is offered on the card that appears once the file is sealed.
  const [saved, setSaved] = useState<Meeting | null>(null)
  const [stopFailed, setStopFailed] = useState(false)
  const [saveTitle, setSaveTitle] = useState('')
  const [nameError, setNameError] = useState<string | null>(null)
  const [nameSaved, setNameSaved] = useState(false)
  /** What the host knows about this meeting's notes; the request is its own job. */
  const [notesState, setNotesState] = useState<'none' | 'requested' | 'existing' | 'failed'>('none')
  const [notesError, setNotesError] = useState<string | null>(null)
  /** The notes choice made while recording, kept on the host per meeting. */
  const [summaryWanted, setSummaryWanted] = useState(false)
  /** Set once the reader has answered, so a slow host read cannot overrule it. */
  const wantedTouched = useRef(false)
  // Lines the reader struck out while the meeting runs. The transcript that
  // counts is written afterwards, so the mark is recorded as a time range and
  // shown here as a struck-through line until the final pass drops it.
  const [struck, setStruck] = useState<Set<string>>(new Set())
  const [pendingLiveDelete, setPendingLiveDelete] = useState<
    { atMs: number; text: string; startMs: number; endMs: number; removed?: string } | null
  >(null)

  // Import lives here as well as in the archive, so a file can be handed to the
  // same flow without leaving the recorder.
  const importFlow = useMeetingImport(
    useCallback((meeting: Meeting) => navigate(`/meetings/${meeting.id}`), [navigate]),
  )

  const active = recording.active
  const paused = recording.snapshot.state === 'paused'
  const state = recording.snapshot.state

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

  // The notes choice made while recording belongs to the meeting, not to this
  // screen: the floating control and the host's own supervisor read the same
  // answer, so the console shows what the host says instead of a second copy.
  useEffect(() => {
    if (!host || !active) return
    const meetingId = recording.snapshot.meetingId
    if (!meetingId) return
    let stopped = false
    void summaryRequested(meetingId)
      .then((wanted) => {
        if (!stopped && !wantedTouched.current) setSummaryWanted(wanted)
      })
      .catch(() => {
        // A host that cannot answer leaves the choice at its default; the
        // answer after the save is what actually decides.
      })
    return () => {
      stopped = true
    }
  }, [active, host, recording.snapshot.meetingId])

  /** Follow the newest line again, and say so in the one place that shows it. */
  const follow = useCallback((next: boolean) => {
    if (followLive.current === next) return
    followLive.current = next
    setAtLatest(next)
  }, [])

  // A transcript that grows must not scroll away from the reader: new lines push
  // the list down, and the view stays where it was — which is exactly where the
  // old lines were, so the new ones land off-screen. Follow the bottom unless
  // the reader scrolled up or is selecting text in it.
  useEffect(() => {
    const body = liveBodyRef.current
    if (!body) return
    const onScroll = () => follow(atLiveEdge(body.scrollHeight, body.scrollTop, body.clientHeight))
    body.onscroll = onScroll
    return () => {
      body.onscroll = null
    }
  }, [active, follow])

  const shown = useMemo<Array<{ atMs: number; text: string }>>(() => {
    if (transcript && transcript.segments.length > 0) {
      return orderLines(transcript.segments.map((segment) => ({ atMs: segment.startMs, text: segment.text })))
    }
    return orderLines(live)
  }, [live, transcript])

  useEffect(() => {
    const body = liveBodyRef.current
    if (!body || !followLive.current) return
    // Someone has a sentence selected: that is a reading position, not a
    // scrolled-away list, and moving it would take the words from under them.
    if (selectionWithin(body)) return
    body.scrollTop = body.scrollHeight
  }, [active, shown.length])

  // The console is two rows narrower than one, so the space left for the
  // transcript changes without a single line arriving. Keep the last sentence in
  // view when that happens, unless the reader is somewhere else on purpose.
  useEffect(() => {
    const body = liveBodyRef.current
    if (!body || typeof ResizeObserver === 'undefined') return
    const observer = new ResizeObserver(() => {
      if (!followLive.current || selectionWithin(body)) return
      body.scrollTop = body.scrollHeight
    })
    observer.observe(body)
    return () => observer.disconnect()
  }, [active])

  /** Back to the live edge: the reader asked for the newest sentence. */
  const backToLatest = () => {
    const body = liveBodyRef.current
    if (body) body.scrollTop = body.scrollHeight
    follow(true)
  }

  const begin = async () => {
    setFailure(null)
    setStartedAt(Date.now())
    setFinished(null)
    setTranscript(null)
    // The previous meeting's card is about the meeting that just ended.
    setSaved(null)
    setStopFailed(false)
    setSaveTitle('')
    setNameError(null)
    setNameSaved(false)
    setNotesState('none')
    setNotesError(null)
    setSummaryWanted(false)
    setLive([])
    setLiveNote(null)
    follow(true)
    wantedTouched.current = false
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

  // Stopping asks nothing: the file is sealed first, and only what is left
  // afterwards — a name, the notes — is a choice. Both of those are separate
  // jobs on the host, so each keeps its own outcome and its own retry.

  /** What the host already knows about this meeting's notes.
   *
   *  A file on disk wins over a promise: asking again would start a second turn
   *  for work that is done. A very short recording can land here with both
   *  already true — its final transcript, and the notes, can arrive before the
   *  reader has chosen anything. */
  const readNotes = async (meetingId: string): Promise<'existing' | 'requested' | 'none'> => {
    const files = await meetingArtifacts(meetingId).catch(() => [])
    if (files.some((file) => file.kind === 'html')) return 'existing'
    const wanted = await summaryRequested(meetingId).catch(() => false)
    return wanted ? 'requested' : 'none'
  }

  /** Ask for the notes, and only that: a retry repeats this step alone. */
  const requestNotes = async (meetingId: string) => {
    setNotesError(null)
    const known = await readNotes(meetingId)
    if (known !== 'none') {
      setNotesState(known)
      return
    }
    try {
      // Stored on the host: the supervisor reads it when the transcript lands,
      // which may be long after this window is gone.
      await setSummaryRequested(meetingId, true)
      setNotesState('requested')
    } catch (failure) {
      setNotesError(errorCode(failure))
      setNotesState('failed')
    }
  }

  /**
   * End the recording.
   *
   * One press, one stop, no question in between. A host that hands nothing
   * back did not save anything, so the controls stay live and the note under
   * them says whether the recorder is still running.
   */
  const end = async () => {
    if (recording.stopping) return
    setStopFailed(false)
    setNameError(null)
    setNameSaved(false)
    setNotesError(null)
    setNotesState('none')
    const meeting = await recording.stop()
    if (!meeting) {
      setStopFailed(true)
      return
    }
    setSaved(meeting)
    setFinished({ meeting, activeJob: null, transcriptVersions: [] })
    const known = await readNotes(meeting.id)
    if (known !== 'none') {
      setNotesState(known)
      return
    }
    if (summaryWanted) {
      // Chosen while recording. The host may have missed that write, so the
      // promise is made again now that the meeting is certainly saved.
      await requestNotes(meeting.id)
    }
  }

  /**
   * The meeting whose file the host has sealed.
   *
   * Two ways in: this window pressed stop, or the floating control did while the
   * reader was somewhere else. Both end on the same card, which is the only
   * thing the page has left to say.
   */
  const sealed = saved ?? (ended ? (finished?.meeting ?? null) : null)

  /** Name the meeting, on its own: a failed rename leaves the notes alone. */
  const saveName = async () => {
    const target = sealed
    if (!target) return
    setNameError(null)
    setNameSaved(false)
    // A name is optional. Blank is not "no title" but "you name it": the marker
    // tells the agent to read the meeting and choose one, and the host adopts
    // whatever it wrote into the notes.
    const wanted = saveTitle.trim()
    const title = wanted === '' ? UNTITLED : wanted
    if (title === target.title) {
      setNameSaved(true)
      return
    }
    try {
      const renamed = await renameMeeting(target.id, title)
      setSaved(renamed)
      setFinished((current) => (current ? { ...current, meeting: renamed } : current))
      setNameSaved(true)
    } catch (failure) {
      setNameError(errorCode(failure))
    }
  }

  /** The notes choice is a preference, not a question at the end. */
  const setWanted = async (wanted: boolean) => {
    wantedTouched.current = true
    setSummaryWanted(wanted)
    const meetingId = recording.snapshot.meetingId
    if (!meetingId) return
    // A write that fails here is not lost: the choice is sent again once the
    // meeting is saved.
    await setSummaryRequested(meetingId, wanted).catch(() => {})
  }

  /** The moment a transcript position happened, for the row's own stamp. */
  const baseAt = startedAt ?? (finished ? Date.parse(finished.meeting.createdAt) : null)

  // Sources shown as two meters: the microphone in both modes, the system audio
  // only when it is actually being captured.
  const dualCapture = (recording.snapshot.mode || mode) === 'dual' && canDual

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
      {recording.error && !stopFailed && (
        <p className="mtg-note mtg-note-error" role="alert">
          {errorText(t, recording.error)}
        </p>
      )}
      {importFlow.failure && (
        <p className="mtg-note mtg-note-error" role="alert">
          {errorText(t, importFlow.failure)}
        </p>
      )}

      {!active && !sealed && (
        // Ready: one column, the shape of the meeting decided before it starts.
        // Nothing here ticks — an empty transcript frame with a 00:00 clock only
        // said "nothing is happening" four times over.
        <section className="mtg-prep" aria-labelledby="mtg-prep-title">
          <div className="mtg-prep-card">
            <h2 id="mtg-prep-title" className="mtg-prep-title">
              {t('meetings.prepTitle')}
            </h2>

            {canDual ? (
              <div className="mtg-prep-field">
                <span id="mtg-mode-label" className="mtg-field-label">
                  {t('meetings.mode')}
                </span>
                <div className="mtg-seg" role="group" aria-labelledby="mtg-mode-label">
                  <button
                    type="button"
                    data-active={mode === 'dual'}
                    onClick={() => setMode('dual')}
                    aria-pressed={mode === 'dual'}
                  >
                    {t('meetings.mode.dual')}
                  </button>
                  <button
                    type="button"
                    data-active={mode === 'mic'}
                    onClick={() => setMode('mic')}
                    aria-pressed={mode === 'mic'}
                  >
                    {t('meetings.mode.mic')}
                  </button>
                </div>
              </div>
            ) : (
              <p className="mtg-prep-note">{t('meetings.mode.mic')}</p>
            )}

            <label className="mtg-prep-field" htmlFor="mtg-input">
              <span className="mtg-field-label">{t('meetings.input')}</span>
              <div className="mtg-chip-select">
                <Icon name="mic" size={13} />
                <select
                  id="mtg-input"
                  value={inputDevice}
                  onChange={(event) => setInputDevice(event.target.value)}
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
              <label className="mtg-prep-field" htmlFor="mtg-output">
                <span className="mtg-field-label">{t('meetings.output')}</span>
                <div className="mtg-chip-select">
                  <Icon name="globe" size={13} />
                  <select
                    id="mtg-output"
                    value={outputDevice}
                    onChange={(event) => setOutputDevice(event.target.value)}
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

            <div className="mtg-prep-meta">
              <span>{t('meetings.language')}</span>
              <span>{language?.effective ?? t('meetings.language.auto')}</span>
            </div>
            {/* The choices above are about this meeting only: they are not saved
                as the next recording's defaults. */}
            <p className="mtg-prep-note">{t('meetings.onlyThisRecording')}</p>

            <div className="mtg-prep-actions">
              <button
                type="button"
                className="mtg-btn mtg-btn-primary mtg-prep-start"
                onClick={() => void begin()}
                disabled={!host || recording.busy}
              >
                <Icon name="mic" size={15} />
                {t('meetings.start')}
              </button>
              <button
                type="button"
                className="mtg-btn mtg-btn-quiet"
                onClick={() => void importFlow.start()}
                disabled={!host || importFlow.importing}
                aria-busy={importFlow.importing}
              >
                {importFlow.importing ? (
                  <span className="mtg-spinner" aria-hidden="true" />
                ) : (
                  <Icon name="upload" size={14} />
                )}
                {importFlow.importing ? t('meetings.importing') : t('meetings.import')}
              </button>
            </div>

            {importFlow.importing && (
              <div className="mtg-prep-importing" role="status" aria-live="polite">
                <span className="mtg-spinner" aria-hidden="true" />
                <span className="mtg-prep-importing-copy">{t('meetings.importingHint')}</span>
                <button
                  type="button"
                  className="mtg-btn mtg-btn-quiet"
                  onClick={() => void importFlow.cancel()}
                >
                  {t('meetings.cancel')}
                </button>
              </div>
            )}

            {!host && <p className="mtg-prep-note">{t('meetings.noHost')}</p>}

            <p className="mtg-prep-consent">
              <Icon name="shield" size={15} />
              {t('meetings.consentNote')}
            </p>
          </div>
        </section>
      )}

      {active && !sealed && (
        <section className="mtg-stage-card" aria-labelledby="mtg-live-title">
          {/* Header and the "lagging" note travel together: the card is a grid of
              three rows, and a fourth child would land in an implicit row — the
              body would shrink to its content and jump on every new line. */}
          <div className="mtg-stage-top">
            <header className="mtg-stage-head">
              <div>
                <h2 id="mtg-live-title">{t('meetings.transcript')}</h2>
              </div>
              <div className="mtg-stage-meta">
                <span className="mtg-stage-status" data-state={paused ? 'paused' : 'recording'} role="status">
                  <i className="mtg-state-dot" aria-hidden="true" />
                  {paused ? t('meetings.state.paused') : t('meetings.state.recording')}
                </span>
                {/* How far into the recording this is. The time of day belongs on
                    the lines, where a reader wants to know when something was
                    said. */}
                <span className="mtg-clock" aria-live="off">
                  <Icon name="clock" size={14} />
                  {formatDuration(elapsed)}
                </span>
              </div>
            </header>
            {/* The slot is always here, empty or not: a note that pushes the
                transcript down when it appears would move the line being read. */}
            <p className="mtg-live-note" role="status">
              {liveNote}
            </p>
          </div>

          <div className="mtg-stage-body-wrap">
            <div
              className="mtg-stage-body"
              tabIndex={0}
              ref={liveBodyRef}
              aria-label={t('meetings.transcriptByTime')}
            >
              {shown.length > 0 ? (
                <ol className="mtg-segments">
                  {shown.map((line) => (
                    <li key={line.atMs} className="mtg-segment-row">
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
                          setPendingLiveDelete({
                            atMs: line.atMs,
                            text: line.text,
                            startMs: start,
                            endMs: end,
                            removed: picked,
                          })
                          selection?.removeAllRanges()
                        }}
                      >
                        <span className="mtg-stamp">
                          {baseAt && Number.isFinite(baseAt)
                            ? clockOf(baseAt + line.atMs)
                            : formatStamp(line.atMs)}
                        </span>
                        <span
                          className={`mtg-segment-text${struck.has(`${line.atMs}`) ? ' is-struck' : ''}`}
                        >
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
                </ol>
              ) : (
                <div className="mtg-stage-empty">
                  <span className="mtg-empty-tile" aria-hidden="true">
                    <Icon name="mic" size={22} />
                  </span>
                  <strong>{paused ? t('meetings.state.paused') : t('meetings.liveRecording')}</strong>
                  <p>{t('meetings.livePending')}</p>
                </div>
              )}
            </div>

            {!atLatest && (
              <button type="button" className="mtg-follow-btn" onClick={backToLatest}>
                <Icon name="download" size={13} />
                {t('meetings.followLatest')}
              </button>
            )}
          </div>

          {/* The console is the card's floor: what is being captured on the
              left, the one round control in the middle, the ending on the right. */}
          <footer className="mtg-console" data-state={state}>
            <div className="mtg-console-sources" role="group" aria-label={t('meetings.levels')}>
              <SourceMeters
                showSystem={dualCapture}
                paused={paused || state === 'finalizing'}
                labels={{ mic: t('meetings.source.mic'), system: t('meetings.source.system') }}
                stateText={{
                  paused: t('meetings.state.paused'),
                  quiet: t('meetings.levels.quiet'),
                  missing: t('meetings.levels.missing'),
                }}
              />
            </div>

            <div className="mtg-console-center">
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
              {/* The button carries its word as well as its icon: a bare circle
                  does not say whether pressing it pauses or ends. */}
              <span className="mtg-orb-label" aria-hidden="true">
                {paused ? t('meetings.resume') : t('meetings.pause')}
              </span>
            </div>

            <div className="mtg-console-actions">
              <button
                type="button"
                role="switch"
                aria-checked={summaryWanted}
                className="mtg-stage-switch"
                onClick={() => void setWanted(!summaryWanted)}
                disabled={recording.stopping}
              >
                <span className="mtg-switch-track" aria-hidden="true">
                  <i />
                </span>
                {t('meetings.summary.wanted')}
              </button>
              {/* Ending is one press and one call: nothing is asked on the way,
                  and while the host is sealing the file the same button says so
                  instead of staying pressable. */}
              <button
                type="button"
                className="mtg-stop-btn"
                onClick={() => void end()}
                disabled={recording.stopping}
                aria-busy={recording.stopping}
                aria-label={recording.stopping ? t('meetings.stopping') : t('meetings.stopSave')}
                title={recording.stopping ? t('meetings.stopping') : t('meetings.stopSave')}
              >
                {recording.stopping ? (
                  <span className="mtg-spinner" aria-hidden="true" />
                ) : (
                  <Icon name="stop" size={14} />
                )}
                <span>{recording.stopping ? t('meetings.stopping') : t('meetings.stopSave')}</span>
              </button>
            </div>
          </footer>
        </section>
      )}

      {stopFailed && (
        <p className="mtg-note mtg-note-error" role="alert">
          {recording.error
            ? t('meetings.stopFailed', { message: errorText(t, recording.error) })
            : t('meetings.stopRefused')}
          {active ? ` ${t('meetings.stopStillRunning')}` : ''}
        </p>
      )}

      {!active && sealed && (
        // Only what is left once the file is sealed. One primary action — the
        // transcript — and the two optional jobs demoted to quiet buttons: the
        // meeting is saved, so asking for a name or the notes is not the reason
        // the card exists.
        <section className="mtg-saved" aria-labelledby="mtg-saved-title">
          <header className="mtg-saved-head">
            <h2 id="mtg-saved-title">
              <Icon name="check" size={15} />
              {t('meetings.stopSaved')}
            </h2>
            <Link className="mtg-btn mtg-btn-primary" to={`/meetings/${sealed.id}`}>
              {t('meetings.openTranscript')}
              <Icon name="chevron" size={12} />
            </Link>
          </header>

          <p className="mtg-saved-meta">
            {sealed.title || t('meetings.untitled')}
            {' · '}
            {formatWhen(sealed.createdAt)}
            {' · '}
            {formatDuration(sealed.durationMs)}
          </p>

          <div className="mtg-saved-row">
            <label className="mtg-saved-field" htmlFor="mtg-save-title">
              <span>{t('meetings.summary.name')}</span>
              <input
                id="mtg-save-title"
                type="text"
                value={saveTitle}
                onChange={(event) => setSaveTitle(event.target.value)}
                onKeyDown={(event) => {
                  if (event.key === 'Enter') void saveName()
                }}
                placeholder={t('meetings.summary.namePlaceholder')}
                maxLength={80}
              />
            </label>
            <button
              type="button"
              className="mtg-btn mtg-btn-quiet"
              onClick={() => void saveName()}
            >
              {t('meetings.saveName')}
            </button>
          </div>

          {(notesState === 'none' || notesState === 'failed') && (
            <div className="mtg-saved-secondary">
              <button
                type="button"
                className="mtg-btn mtg-btn-quiet"
                onClick={() => void requestNotes(sealed.id)}
              >
                {notesState === 'failed'
                  ? t('meetings.summary.retry')
                  : t('meetings.summary.confirm')}
              </button>
            </div>
          )}

          {nameSaved && (
            <p className="mtg-saved-note" role="status">
              {t('meetings.nameSaved')}
            </p>
          )}
          {nameError && (
            <p className="mtg-saved-note mtg-note-error" role="alert">
              {t('meetings.nameFailed', { message: errorText(t, nameError) })}
            </p>
          )}
          {notesState === 'requested' && (
            <p className="mtg-saved-note" role="status">
              {t('meetings.summary.requested')}
            </p>
          )}
          {notesState === 'existing' && (
            <p className="mtg-saved-note" role="status">
              {t('meetings.summary.existing')}
            </p>
          )}
          {notesState === 'failed' && (
            <p className="mtg-saved-note mtg-note-error" role="alert">
              {t('meetings.summary.failed', { message: errorText(t, notesError) })}
            </p>
          )}
        </section>
      )}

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

      {active && (
        <p className="mtg-footnote">
          <Icon name="shield" size={15} />
          {t('meetings.consentNote')}
        </p>
      )}
    </div>
  )
}

/** One reading of both sources, drawn as two meters.
 *
 *  This is the only part of the page that changes twenty times a second, so the
 *  loop lives here: a level change repaints two bars, not the transcript above
 *  them. It is mounted with the console — one interval for the whole recording,
 *  whatever the recording state — and torn down with it, so leaving the screen
 *  (or ending the meeting) leaves nothing behind.
 *
 *  The two channels are read, not merged: a microphone that picks up nobody and
 *  a system playing a call are two different facts, and the max of the two says
 *  neither of them. */
function SourceMeters({
  showSystem,
  paused,
  labels,
  stateText,
}: {
  showSystem: boolean
  paused: boolean
  labels: { mic: string; system: string }
  stateText: { paused: string; quiet: string; missing: string }
}) {
  const [reading, setReading] = useState<{ state: string; mic: number; system: number; missing: boolean }>({
    state: '',
    mic: 0,
    system: 0,
    missing: false,
  })

  useEffect(() => {
    let stopped = false
    const pull = async () => {
      try {
        const view = await meetingLevels()
        if (stopped) return
        setReading({
          state: view.state,
          mic: levelValue(view.micLevel),
          system: levelValue(view.systemLevel),
          missing: false,
        })
      } catch {
        // Losing the meter is not worth a message, but it is worth saying: an
        // empty bar reads as silence, and this is "no reading".
        if (stopped) return
        setReading((previous) => ({ state: previous.state, mic: 0, system: 0, missing: true }))
      }
    }
    void pull()
    const timer = window.setInterval(() => void pull(), LEVELS_POLL_MS)
    return () => {
      stopped = true
      window.clearInterval(timer)
    }
  }, [])

  // The host is the truth about the pause: the snapshot can be a second behind
  // its own meters, and a held bar would say "still listening" after a pause.
  const resting = paused || reading.state === 'paused' || reading.state === 'finalizing'

  const meter = (key: 'mic' | 'system') => {
    const raw = key === 'mic' ? reading.mic : reading.system
    const percent = levelPercent(raw)
    const quiet = isQuiet(raw)
    const note = resting ? stateText.paused : reading.missing ? stateText.missing : quiet ? stateText.quiet : ''
    return (
      <div
        key={key}
        className="mtg-src"
        role="meter"
        aria-label={labels[key]}
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={reading.missing ? undefined : resting ? 0 : percent}
        aria-valuetext={note || `${percent}%`}
        data-quiet={(resting ? false : quiet) || undefined}
        data-missing={reading.missing || undefined}
      >
        <span className="mtg-src-head">
          <span className="mtg-src-label">{labels[key]}</span>
          <span className="mtg-src-note">{note}</span>
        </span>
        <span className="mtg-src-track" aria-hidden="true">
          <i style={{ width: `${reading.missing || resting ? 0 : percent}%` }} />
        </span>
      </div>
    )
  }

  return (
    <div className="mtg-srcs" data-count={showSystem ? 2 : 1}>
      {meter('mic')}
      {showSystem && meter('system')}
    </div>
  )
}
