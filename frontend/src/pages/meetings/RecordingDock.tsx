// The recording control that follows the user around.
//
// It is mounted by the shell, not by a page, because the whole point is that
// leaving `/meetings` must not end a recording. The host owns the audio; this
// only renders its snapshot and sends intents.

import { useEffect, useState } from 'react'
import { useLocation, useNavigate } from 'react-router-dom'
import { useI18n } from '../../i18n/LanguageProvider'
import Icon from '../../shell/Icon'
import { formatDuration, type Meeting } from '../../meetings/client'
import { useElapsedMs, useRecording } from '../../meetings/RecordingProvider'
import './meetings.css'

/**
 * Whether the floating control belongs on the page being shown.
 *
 * Outside the component so the rule can be tested without a Tauri host: the
 * control must never appear on `/meetings` (the page already shows the same
 * controls) and never when nothing is being recorded.
 */
export function dockVisible(pathname: string, state: string): boolean {
  if (state === 'idle' || state === '') return false
  return !meetingsPage(pathname)
}

/** Whether the page shown already carries the same recording controls. */
export function meetingsPage(pathname: string): boolean {
  return pathname.startsWith('/meetings')
}

export default function RecordingDock() {
  const { t } = useI18n()
  const navigate = useNavigate()
  const location = useLocation()
  const recording = useRecording()
  const elapsed = useElapsedMs(recording.snapshot)
  // The confirmation outlives the recording: once the host reports `idle`
  // there is nothing live left to control, but the reader still needs to know
  // the file is sealed and where the transcript is.
  const [saved, setSaved] = useState<Meeting | null>(null)
  const [stopFailed, setStopFailed] = useState(false)

  // A new recording makes the last one's confirmation stale.
  useEffect(() => {
    if (recording.active) setSaved(null)
  }, [recording.active])

  /** One press, one stop; the provider shares the call with every other entry. */
  const end = async () => {
    if (recording.stopping) return
    setStopFailed(false)
    const meeting = await recording.stop()
    if (!meeting) {
      // Nothing came back, so nothing was saved. The dock goes on showing the
      // live state, which is what says the recording is still running.
      setStopFailed(true)
      return
    }
    setSaved(meeting)
  }

  if (saved) {
    // The meetings page already says all of this, in the same words.
    if (meetingsPage(location.pathname)) return null
    return (
      <div className="mtg-dock" role="status">
        <Icon name="check" size={13} />
        <span className="mtg-dock-saved">{t('meetings.stopSaved')}</span>
        <button
          type="button"
          className="mtg-dock-btn"
          onClick={() => navigate(`/meetings/${saved.id}`)}
        >
          {t('meetings.openTranscript')}
        </button>
        <button
          type="button"
          className="mtg-dock-btn mtg-dock-quiet"
          onClick={() => setSaved(null)}
          aria-label={t('meetings.close')}
          title={t('meetings.close')}
        >
          <Icon name="x" size={12} />
        </button>
      </div>
    )
  }

  // Nothing to control, or the page already shows the same controls.
  if (!recording.active) return null
  if (!dockVisible(location.pathname, recording.snapshot.state)) return null

  const paused = recording.snapshot.state === 'paused'
  const saving = recording.snapshot.state === 'finalizing'
  const meetingId = recording.snapshot.meetingId

  return (
    <div className="mtg-dock" role="region" aria-label={t('meetings.dock')} data-state={recording.snapshot.state}>
      <span className={paused ? 'mtg-dot mtg-dot-paused' : 'mtg-dot'} aria-hidden="true" />
      <span className="mtg-dock-time">{formatDuration(elapsed)}</span>
      <span className="mtg-dock-state">
        {saving
          ? t('meetings.state.finalizing')
          : paused
            ? t('meetings.state.paused')
            : t('meetings.state.recording')}
      </span>
      {stopFailed && <span className="mtg-dock-failed">{t('meetings.stopStillRunning')}</span>}
      <button
        type="button"
        className="mtg-dock-btn"
        onClick={() => void (paused ? recording.resume() : recording.pause())}
        disabled={recording.busy || saving}
        aria-label={paused ? t('meetings.resume') : t('meetings.pause')}
      >
        <Icon name={paused ? 'play' : 'pause'} size={13} />
        <span>{paused ? t('meetings.resume') : t('meetings.pause')}</span>
      </button>
      <button
        type="button"
        className="mtg-dock-btn mtg-dock-stop"
        onClick={() => void end()}
        disabled={recording.stopping || saving}
        aria-busy={recording.stopping}
        aria-label={recording.stopping ? t('meetings.stopping') : t('meetings.stop')}
      >
        {recording.stopping ? (
          <span className="mtg-spinner" aria-hidden="true" />
        ) : (
          <Icon name="stop" size={13} />
        )}
        <span>{recording.stopping ? t('meetings.stopping') : t('meetings.stop')}</span>
      </button>
      <button
        type="button"
        className="mtg-dock-btn mtg-dock-quiet"
        onClick={() => navigate(`/meetings/${meetingId}`)}
        disabled={saving}
      >
        {t('meetings.dockOpen')}
      </button>
    </div>
  )
}
