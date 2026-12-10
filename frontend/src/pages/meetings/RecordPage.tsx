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

import { useCallback, useEffect, useState } from 'react'
import { Link, useNavigate } from 'react-router-dom'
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
  meetingTranscript,
  showMeetingOverlay,
  type AudioDeviceInfo,
  type LanguageSetting,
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
  const navigate = useNavigate()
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

  const state = recording.snapshot.state
  const headline = active
    ? paused
      ? t('meetings.state.paused')
      : t('meetings.state.recording')
    : finished
      ? t('meetings.job.running')
      : t('meetings.state.idle')

  return (
    <div className="mtg-page mtg-record">
      <header className="mtg-head">
        <div>
          <h1>{t('meetings.recordTitle')}</h1>
          <p className="mtg-sub">{t('meetings.recordIntro')}</p>
        </div>
        <div className="mtg-head-actions">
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

      <section className="mtg-section mtg-live-card" aria-labelledby="mtg-live-title">
        <header className="mtg-live-head">
          <div>
            <h2 id="mtg-live-title">{t('meetings.transcript')}</h2>
            <p>{t('meetings.transcriptIntro')}</p>
          </div>
          <div className="mtg-live-meta">
            <span className={`mtg-badge${active ? ' mtg-badge-live' : ''}`} role="status">
              {active && <span className="mtg-dot" aria-hidden="true" />}
              {headline}
            </span>
            <span className="mtg-clock" aria-live="off">
              <Icon name="clock" size={14} />
              {formatDuration(active ? recording.snapshot.activeMs : (finished?.meeting.durationMs ?? 0))}
            </span>
          </div>
        </header>

        <div className="mtg-live-body">
          {transcript && transcript.segments.length > 0 ? (
            <ol className="mtg-segments">
              {transcript.segments.slice(0, 8).map((segment) => (
                <li key={segment.segmentId}>
                  <div className="mtg-segment mtg-segment-static">
                    <span className="mtg-stamp">{formatStamp(segment.startMs)}</span>
                    <span className="mtg-segment-text">{segment.text}</span>
                  </div>
                </li>
              ))}
            </ol>
          ) : (
            <div className="mtg-live-empty">
              <span className="mtg-empty-tile" aria-hidden="true">
                <Icon name="mic" size={20} />
              </span>
              <strong>
                {active ? t('meetings.liveRecording') : finished ? t('meetings.liveTranscribing') : t('meetings.liveIdle')}
              </strong>
              <p>{active || finished ? t('meetings.livePending') : t('meetings.liveIdleInfo')}</p>
            </div>
          )}
        </div>

        <div className="mtg-console" data-state={state}>
          <div className="mtg-console-side">
            {/* Device pickers as chips: the native menu is still there (and
                still keyboard- and screen-reader-friendly), but the closed
                control looks like part of the console instead of a form. */}
            <div className="mtg-device">
              <span className="mtg-device-label" id="mtg-input-label">
                {t('meetings.input')}
              </span>
              <div className="mtg-chip-select">
                <Icon name="mic" size={13} />
                <select
                  id="mtg-input"
                  value={inputDevice}
                  onChange={(event) => setInputDevice(event.target.value)}
                  disabled={active}
                  aria-labelledby="mtg-input-label"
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
            </div>

            {canDual && mode === 'dual' && (
              <div className="mtg-device">
                <span className="mtg-device-label" id="mtg-output-label">
                  {t('meetings.output')}
                </span>
                <div className="mtg-chip-select">
                  <Icon name="globe" size={13} />
                  <select
                    id="mtg-output"
                    value={outputDevice}
                    onChange={(event) => setOutputDevice(event.target.value)}
                    disabled={active}
                    aria-labelledby="mtg-output-label"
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
              </div>
            )}

            {canDual && (
              <div className="mtg-device">
                <span className="mtg-device-label">{t('meetings.mode')}</span>
                <div className="mtg-seg" role="group" aria-label={t('meetings.mode')}>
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

            <span className="mtg-console-note">
              {t('meetings.languageEffective', { language: language?.effective ?? 'auto' })}
            </span>
          </div>

          <div className="mtg-recorder">
            <div className="mtg-orb">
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
            <span className="mtg-recorder-label">
              {active
                ? paused
                  ? t('meetings.resume')
                  : t('meetings.pause')
                : t('meetings.start')}
            </span>
            <span className="mtg-recorder-state">
              <i aria-hidden="true" />
              {active ? (paused ? t('meetings.state.paused') : t('meetings.state.recording')) : t('meetings.state.idle')}
            </span>
          </div>

          <div className="mtg-console-actions">
            <button
              type="button"
              className="mtg-btn mtg-btn-quiet"
              onClick={() => void showMeetingOverlay().catch(() => {})}
              disabled={!host}
            >
              <Icon name="external" size={14} />
              {t('meetings.desktopOverlay')}
            </button>
            {active ? (
              <button
                type="button"
                className="mtg-btn mtg-btn-danger"
                onClick={() => void stop()}
                disabled={recording.busy}
              >
                <Icon name="stop" size={14} />
                {t('meetings.stopSave')}
              </button>
            ) : (
              <button
                type="button"
                className="mtg-btn"
                onClick={() => navigate('/meetings/history')}
              >
                {t('meetings.openHistory')}
              </button>
            )}
          </div>
        </div>
      </section>

      <p className="mtg-footnote">
        <Icon name="shield" size={15} />
        {t('meetings.consentNote')}
      </p>
    </div>
  )
}
