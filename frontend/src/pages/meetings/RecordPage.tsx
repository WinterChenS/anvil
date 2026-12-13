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
import { useRecording } from '../../meetings/RecordingProvider'
import { errorText } from './MeetingsPage'
import './meetings.css'

/** Time of day, to the second: what the header shows while a meeting runs. */
function clockOf(epochMs: number): string {
  const at = new Date(epochMs)
  const pad = (value: number) => String(value).padStart(2, '0')
  return `${pad(at.getHours())}:${pad(at.getMinutes())}:${pad(at.getSeconds())}`
}

/** The placeholder a blank name becomes, so the agent knows to choose one. */
const UNTITLED = '未命名'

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
  /** When the audio panel opened, so its own click cannot close it. */
  const panelOpenedAt = useRef(0)
  const [live, setLive] = useState<LiveLine[]>([])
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
  }, [live.length])
  const [liveNote, setLiveNote] = useState<string | null>(null)
  // Wall clock for the header: the reader wants to know what time it is, not how
  // long the counter has been running. Elapsed time still drives everything
  // else, and the transcript keeps its own timestamps.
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

  /** Name the meeting, on its own: a failed rename leaves the notes alone. */
  const saveName = async () => {
    if (!saved) return
    setNameError(null)
    setNameSaved(false)
    // A name is optional. Blank is not "no title" but "you name it": the marker
    // tells the agent to read the meeting and choose one, and the host adopts
    // whatever it wrote into the notes.
    const wanted = saveTitle.trim()
    const title = wanted === '' ? UNTITLED : wanted
    if (title === saved.title) {
      setNameSaved(true)
      return
    }
    try {
      const renamed = await renameMeeting(saved.id, title)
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
      {recording.error && !stopFailed && (
        <p className="mtg-note mtg-note-error" role="alert">
          {errorText(t, recording.error)}
        </p>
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
        </header>
        {liveNote && (
          <p className="mtg-live-note" role="status">
            {liveNote}
          </p>
        )}
        </div>

        <div className="mtg-stage-body" tabIndex={0} ref={liveBodyRef}>
          {shown.length > 0 ? (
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
                      <TypedLine
                        text={line.text}
                        // Only the line that just arrived types itself: the rest
                        // were read already, and re-typing them on every poll
                        // would be a page that never settles.
                        animate={live.length === shown.length && index === shown.length - 1}
                      />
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

        {/* The console is the card's floor: the notes choice on the left, the
            one button in the middle, ending on the right. Everything that
            shapes the capture lives in the orb's own popover. */}
        <footer className="mtg-stage" data-state={state}>
          <div className="mtg-stage-left">
            {active && (
              // Asking for the notes is a preference, not a question at the
              // end: it is set here while the meeting runs, so ending the
              // recording never has to wait for an answer.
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
            )}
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
          </div>

          <div className="mtg-stage-actions">
            {active && (
              // Ending is one press and one call: nothing is asked on the way,
              // and while the host is sealing the file the same button says so
              // instead of staying pressable.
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
            )}
          </div>
        </footer>
      </section>

      {stopFailed && (
        <p className="mtg-note mtg-note-error" role="alert">
          {recording.error
            ? t('meetings.stopFailed', { message: errorText(t, recording.error) })
            : t('meetings.stopRefused')}
          {active ? ` ${t('meetings.stopStillRunning')}` : ''}
        </p>
      )}

      {saved && (
        // Only what is left once the file is sealed: a name, the notes, and the
        // way into the transcript. Both of those are separate jobs on the host,
        // so each reports its own failure and can be retried on its own.
        <section className="mtg-saved" aria-labelledby="mtg-saved-title">
          <header className="mtg-saved-head">
            <h2 id="mtg-saved-title">
              <Icon name="check" size={15} />
              {t('meetings.stopSaved')}
            </h2>
            <Link className="mtg-btn" to={`/meetings/${saved.id}`}>
              {t('meetings.openTranscript')}
              <Icon name="chevron" size={12} />
            </Link>
          </header>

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
            <button type="button" className="mtg-btn" onClick={() => void saveName()}>
              {t('meetings.saveName')}
            </button>
            {(notesState === 'none' || notesState === 'failed') && (
              <button
                type="button"
                className="mtg-btn mtg-btn-primary"
                onClick={() => void requestNotes(saved.id)}
              >
                {notesState === 'failed'
                  ? t('meetings.summary.retry')
                  : t('meetings.summary.confirm')}
              </button>
            )}
          </div>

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
