// Meetings: the list, the recorder and the model's state.
//
// The recorder is not owned here — `useRecording` reads the host's one snapshot
// — so this page can be left and reopened without ending a recording, and the
// floating control elsewhere shows the same seconds.

import { useCallback, useEffect, useState } from 'react'
import { useNavigate } from 'react-router-dom'
import { useI18n } from '../../i18n/LanguageProvider'
import type { MessageKey } from '../../i18n/catalogue'
import Icon from '../../shell/Icon'
import {
  deleteMeeting,
  errorCode,
  formatDuration,
  hasMeetingHost,
  importMeeting,
  installModel,
  isPlayable,
  languageSetting,
  listMeetings,
  meetingCapabilities,
  modelStatus,
  setLanguageSetting,
  type LanguageChoice,
  type LanguageSetting,
  type Meeting,
  type MeetingCapabilities,
  type MeetingPage,
  type ModelStatus,
} from '../../meetings/client'
import { useElapsedMs, useRecording } from '../../meetings/RecordingProvider'
import './meetings.css'

/** The four answers the language select offers, in the order it shows them. */
const LANGUAGE_CHOICES: LanguageChoice[] = ['system', 'zh', 'en', 'auto']

const AUDIO_STATE_KEYS: Record<string, MessageKey> = {
  ready: 'meetings.state.ready',
  interrupted: 'meetings.state.interrupted',
  recoverable: 'meetings.state.recoverable',
  missing: 'meetings.state.missing',
  failed: 'meetings.state.failed',
  recording: 'meetings.state.recording',
}

const ERROR_KEYS: Record<string, MessageKey> = {
  unsupported_audio: 'meetings.error.unsupportedAudio',
  invalid_audio: 'meetings.error.invalidAudio',
  storage_unavailable: 'meetings.error.storage',
  permission_denied: 'meetings.error.permission',
  device_unavailable: 'meetings.error.device',
  unsupported_platform: 'meetings.error.platform',
  recording_busy: 'meetings.error.recordingBusy',
  stale_recording: 'meetings.error.staleRecording',
  model_missing: 'meetings.error.modelMissing',
  model_invalid: 'meetings.error.modelInvalid',
  model_download_failed: 'meetings.error.modelDownload',
  job_busy: 'meetings.error.jobBusy',
  canceled: 'meetings.error.canceled',
  meeting_not_found: 'meetings.error.notFound',
  invalid_id: 'meetings.error.notFound',
  meeting_busy: 'meetings.error.busy',
}

/** One sentence for a stable host code, or the code itself when it is new. */
export function errorText(t: (key: MessageKey) => string, code: string | null): string {
  if (!code) return ''
  const key = ERROR_KEYS[code]
  return key ? t(key) : code
}

/** `18.4 KB`, `1.2 MB` — one decimal above a kilobyte. */
export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 B'
  if (bytes < 1024) return `${Math.round(bytes)} B`
  const units = ['KB', 'MB', 'GB']
  let value = bytes / 1024
  let index = 0
  while (value >= 1024 && index < units.length - 1) {
    value /= 1024
    index += 1
  }
  return `${value >= 10 ? Math.round(value) : value.toFixed(1)} ${units[index]}`
}

/** `12-09 18:40` — enough to recognise a meeting, without a locale library. */
export function formatWhen(iso: string): string {
  const at = new Date(iso)
  if (Number.isNaN(at.getTime())) return iso
  const pad = (value: number) => String(value).padStart(2, '0')
  return `${pad(at.getMonth() + 1)}-${pad(at.getDate())} ${pad(at.getHours())}:${pad(at.getMinutes())}`
}

export default function MeetingsPage() {
  const { t } = useI18n()
  const navigate = useNavigate()
  const host = hasMeetingHost()
  const recording = useRecording()
  const elapsed = useElapsedMs(recording.snapshot)

  const [page, setPage] = useState<MeetingPage>({ items: [], total: 0 })
  const [caps, setCaps] = useState<MeetingCapabilities | null>(null)
  const [model, setModel] = useState<ModelStatus | null>(null)
  const [language, setLanguage] = useState<LanguageSetting | null>(null)
  const [importing, setImporting] = useState(false)
  const [failure, setFailure] = useState<string | null>(null)
  const [loading, setLoading] = useState(host)

  const reload = useCallback(async () => {
    if (!host) return
    try {
      const [listed, status, setting] = await Promise.all([
        listMeetings(),
        modelStatus(),
        languageSetting(),
      ])
      setPage(listed)
      setModel(status)
      setLanguage(setting)
      setFailure(null)
    } catch (error) {
      setFailure(errorCode(error))
    } finally {
      setLoading(false)
    }
  }, [host])

  useEffect(() => {
    if (!host) return
    void reload()
    void meetingCapabilities()
      .then(setCaps)
      .catch(() => setCaps(null))
  }, [host, reload])

  // Every state change of the recorder can change a row: `recording` when one
  // starts, `idle` when it is sealed and the new meeting exists.
  const recorderState = recording.snapshot.state
  const recorderMeeting = recording.snapshot.meetingId
  useEffect(() => {
    if (!host) return
    void reload()
  }, [host, recorderMeeting, recorderState, reload])

  const start = async () => {
    setFailure(null)
    const mode = caps?.canCaptureSystem === false ? 'mic' : 'dual'
    const now = new Date()
    const title = `${t('meetings.defaultTitle')} ${String(now.getHours()).padStart(2, '0')}:${String(
      now.getMinutes(),
    ).padStart(2, '0')}`
    const started = await recording.start({ mode, title })
    if (!started) return
    await reload()
  }

  const importFile = async () => {
    setImporting(true)
    setFailure(null)
    try {
      const meeting = await importMeeting()
      // `null` is the dialog being closed: nothing to report.
      if (meeting) navigate(`/meetings/${meeting.id}`)
      await reload()
    } catch (error) {
      setFailure(errorCode(error))
    } finally {
      setImporting(false)
    }
  }

  const prepareModel = async () => {
    try {
      setModel(await installModel())
    } catch (error) {
      setFailure(errorCode(error))
    }
  }

  const chooseLanguage = async (value: LanguageChoice) => {
    try {
      setLanguage(await setLanguageSetting(value))
    } catch (error) {
      setFailure(errorCode(error))
    }
  }

  const remove = async (meeting: Meeting) => {
    try {
      await deleteMeeting(meeting.id)
      await reload()
    } catch (error) {
      setFailure(errorCode(error))
    }
  }

  const active = recording.active
  const stateLabel = (meeting: Meeting) => {
    if (meeting.id === recording.snapshot.meetingId && active) {
      return recording.snapshot.state === 'paused' ? t('meetings.state.paused') : t('meetings.state.recording')
    }
    const key = AUDIO_STATE_KEYS[meeting.audioState]
    return key ? t(key) : meeting.audioState
  }

  return (
    <div className="mtg-page">
      <header className="mtg-head">
        <div>
          <h1>{t('page.meetings.title')}</h1>
          <p className="mtg-sub">{t('meetings.subtitle')}</p>
        </div>
        <div className="mtg-head-actions">
          {active ? (
            <>
              <span className="mtg-clock" aria-live="off">
                {formatDuration(elapsed)}
              </span>
              <button
                type="button"
                className="mtg-btn"
                onClick={() => (recording.snapshot.state === 'paused' ? recording.resume() : recording.pause())}
                disabled={recording.busy}
              >
                {recording.snapshot.state === 'paused' ? t('meetings.resume') : t('meetings.pause')}
              </button>
              <button
                type="button"
                className="mtg-btn mtg-btn-primary"
                onClick={() => void recording.stop().then(() => reload())}
                disabled={recording.busy}
              >
                {t('meetings.stop')}
              </button>
            </>
          ) : (
            <button
              type="button"
              className="mtg-btn mtg-btn-primary"
              onClick={() => void start()}
              disabled={!host || recording.busy}
            >
              <Icon name="mic" size={14} />
              {t('meetings.start')}
            </button>
          )}
          <button
            type="button"
            className="mtg-btn"
            onClick={() => void importFile()}
            disabled={!host || importing}
          >
            {importing ? t('meetings.importing') : t('meetings.import')}
          </button>
        </div>
      </header>

      {!host && <p className="mtg-note">{t('meetings.noHost')}</p>}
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
      {active && recording.snapshot.errors.length > 0 && (
        <p className="mtg-note mtg-note-error" role="alert">
          {recording.snapshot.errors.join(' · ')}
        </p>
      )}

      <section className="mtg-settings" aria-label={t('meetings.settings')}>
        <div className="mtg-field">
          <label htmlFor="mtg-language">{t('meetings.language')}</label>
          <select
            id="mtg-language"
            value={language?.setting ?? 'system'}
            onChange={(event) => void chooseLanguage(event.target.value as LanguageChoice)}
            disabled={!host || !language}
          >
            {LANGUAGE_CHOICES.map((choice) => (
              <option key={choice} value={choice}>
                {t(`meetings.language.${choice}` as MessageKey, {
                  system: language?.system || t('meetings.language.unknown'),
                })}
              </option>
            ))}
          </select>
          <span className="mtg-hint">
            {t('meetings.languageEffective', { language: language?.effective ?? 'auto' })}
          </span>
        </div>

        <div className="mtg-field">
          <span className="mtg-label">{t('meetings.model')}</span>
          {model?.installed ? (
            <span className="mtg-hint">
              {t('meetings.modelReady', { label: model.label, size: formatBytes(model.bytes) })}
            </span>
          ) : (
            <span className="mtg-model">
              <button
                type="button"
                className="mtg-btn"
                onClick={() => void prepareModel()}
                disabled={!host || model?.downloading}
              >
                {model?.downloading ? t('meetings.modelDownloading') : t('meetings.modelInstall')}
              </button>
              {model && model.bytesOnDisk > 0 && (
                <span className="mtg-hint">
                  {formatBytes(model.bytesOnDisk)} / {formatBytes(model.bytes)}
                </span>
              )}
            </span>
          )}
        </div>
      </section>

      {loading ? (
        <p className="mtg-note">{t('meetings.loading')}</p>
      ) : page.items.length === 0 ? (
        <p className="mtg-empty">{t('meetings.empty')}</p>
      ) : (
        <ul className="mtg-list">
          {page.items.map((meeting) => {
            const live = meeting.id === recording.snapshot.meetingId && active
            return (
              <li key={meeting.id} className="mtg-row" data-meeting={meeting.id}>
                <button
                  type="button"
                  className="mtg-row-main"
                  onClick={() => navigate(`/meetings/${meeting.id}`)}
                >
                  <span className="mtg-row-title">{meeting.title || t('meetings.untitled')}</span>
                  <span className="mtg-row-meta">
                    {meeting.source === 'imported' ? t('meetings.source.imported') : t('meetings.source.recorded')}
                    {' · '}
                    {formatDuration(live ? elapsed : meeting.durationMs)}
                    {' · '}
                    {formatWhen(meeting.createdAt)}
                  </span>
                </button>
                <span className={`mtg-badge${live ? ' mtg-badge-live' : ''}`}>{stateLabel(meeting)}</span>
                {meeting.activeTranscriptVersion > 0 && (
                  <span className="mtg-badge mtg-badge-quiet">
                    {t('meetings.transcriptBadge', { version: meeting.activeTranscriptVersion })}
                  </span>
                )}
                <span className="mtg-row-actions">
                  {isPlayable(meeting) && !live && (
                    <button
                      type="button"
                      className="mtg-btn mtg-btn-quiet"
                      onClick={() => navigate(`/meetings/${meeting.id}`)}
                      aria-label={t('meetings.open', { title: meeting.title || t('meetings.untitled') })}
                    >
                      {t('meetings.openShort')}
                    </button>
                  )}
                  <button
                    type="button"
                    className="mtg-btn mtg-btn-quiet"
                    onClick={() => void remove(meeting)}
                    disabled={live}
                    aria-label={t('meetings.delete', { title: meeting.title || t('meetings.untitled') })}
                  >
                    {t('meetings.deleteShort')}
                  </button>
                </span>
              </li>
            )
          })}
        </ul>
      )}
      <span hidden data-meetings-total={page.total}>
        {page.total}
      </span>
    </div>
  )
}
