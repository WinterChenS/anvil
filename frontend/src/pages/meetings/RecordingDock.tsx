// The recording control that follows the user around.
//
// It is mounted by the shell, not by a page, because the whole point is that
// leaving `/meetings` must not end a recording. The host owns the audio; this
// only renders its snapshot and sends intents.

import { useState } from 'react'
import { useLocation, useNavigate } from 'react-router-dom'
import { useI18n } from '../../i18n/LanguageProvider'
import Icon from '../../shell/Icon'
import { formatDuration, setSummaryRequested } from '../../meetings/client'
import { useElapsedMs, useRecording } from '../../meetings/RecordingProvider'
import StopMeetingDialog from './StopMeetingDialog'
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
  return !pathname.startsWith('/meetings')
}

export default function RecordingDock() {
  const { t } = useI18n()
  const navigate = useNavigate()
  const location = useLocation()
  const recording = useRecording()
  const elapsed = useElapsedMs(recording.snapshot)
  const [askStop, setAskStop] = useState(false)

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
        onClick={() => setAskStop(true)}
        disabled={recording.busy || saving}
        aria-label={t('meetings.stop')}
      >
        <Icon name="stop" size={13} />
        <span>{t('meetings.stop')}</span>
      </button>
      <StopMeetingDialog
        open={askStop}
        busy={recording.busy || saving}
        onCancel={() => setAskStop(false)}
        onStop={(summary) => {
          setAskStop(false)
          void (async () => {
            const meeting = await recording.stop()
            if (!meeting || !summary) return
            try {
              await setSummaryRequested(meeting.id, true)
              navigate(`/meetings/${meeting.id}`)
            } catch {
              // The audio is already saved; the meeting page shows its own
              // failure if the notes promise could not be stored.
            }
          })()
        }}
      />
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
