// Meetings: the list, the recorder and the model's state.
//
// The recorder is not owned here — `useRecording` reads the host's one snapshot
// — so this page can be left and reopened without ending a recording, and the
// floating control elsewhere shows the same seconds.

import { useCallback, useEffect, useRef, useState } from 'react'
import { useNavigate } from 'react-router-dom'
import { useI18n } from '../../i18n/LanguageProvider'
import type { MessageKey } from '../../i18n/catalogue'
import Icon from '../../shell/Icon'
import {
  cancelImport,
  cancelModelDownload,
  deleteMeeting,
  errorCode,
  formatDuration,
  hasMeetingHost,
  importMeeting,
  installModel,
  languageSetting,
  listMeetings,
  meetingCapabilities,
  meetingDevices,
  modelStatus,
  setLanguageSetting,
  type AudioDeviceInfo,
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

/**
 * The badge text: `stateLabel` when it fits a pill, and the short word when the
 * sentence is too long to sit in a row.
 */
function stateShortLabel(meeting: Meeting, t: (key: MessageKey) => string): string {
  if (meeting.audioState === 'interrupted') return t('meetings.state.interruptedShort')
  if (meeting.audioState === 'recoverable') return t('meetings.state.recoverable')
  if (meeting.audioState === 'missing') return t('meetings.state.missing')
  if (meeting.audioState === 'failed') return t('meetings.state.failed')
  if (meeting.audioState === 'recording') return t('meetings.state.recording')
  return t('meetings.state.ready')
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

/** How often the page reads the model's size back while it is downloading. */
const MODEL_POLL_MS = 1000

/** `0`–`100`, floored — how much of the model the host has written. */
export function downloadPercent(model: ModelStatus): number {
  if (!Number.isFinite(model.bytes) || model.bytes <= 0) return 0
  const written = Math.max(0, model.bytesOnDisk)
  return Math.min(100, Math.max(0, Math.floor((written / model.bytes) * 100)))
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
  const [startOpen, setStartOpen] = useState(false)
  const [devices, setDevices] = useState<AudioDeviceInfo[]>([])
  const [deviceFailure, setDeviceFailure] = useState<string | null>(null)
  const [chosenMode, setChosenMode] = useState<'dual' | 'mic'>('dual')
  const [inputDevice, setInputDevice] = useState('')
  const [outputDevice, setOutputDevice] = useState('')
  const [pendingDelete, setPendingDelete] = useState<Meeting | null>(null)
  // The answer that ended a download is remembered so the timer does not keep
  // reading a part-file nothing writes to any more.
  const [settledModel, setSettledModel] = useState<ModelStatus | null>(null)
  const cancelDeleteRef = useRef<HTMLButtonElement>(null)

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
    let live = true
    void meetingDevices()
      .then((list) => {
        if (!live) return
        // A host that answers nothing is an empty list, not a failure: the
        // panel then offers only its default entries.
        const found = Array.isArray(list) ? list : []
        setDevices(found)
        // What the host calls default is what an untouched panel starts on.
        setInputDevice((chosen) => chosen || found.find((d) => d.kind === 'input' && d.isDefault)?.id || '')
        setOutputDevice((chosen) => chosen || found.find((d) => d.kind === 'output' && d.isDefault)?.id || '')
      })
      .catch((error: unknown) => {
        if (live) setDeviceFailure(errorCode(error))
      })
    return () => {
      live = false
    }
  }, [host, reload])

  // A download is followed while the host reports one, or while a part-written
  // file says one was already under way when the page opened. It stops on the
  // first answer that is not `downloading` — that is how a finish, a cancel and
  // a failure all arrive — so the part-file a cancel leaves behind is read once
  // and then left alone.
  const downloadInFlight =
    model !== null &&
    !model.installed &&
    (model.downloading || (model.bytesOnDisk > 0 && model.bytesOnDisk < model.bytes))
  const followingDownload = downloadInFlight && model !== settledModel
  const modelPercent = model ? downloadPercent(model) : 0

  useEffect(() => {
    if (!host || !followingDownload) return
    const timer = window.setInterval(() => {
      void modelStatus()
        .then((next) => {
          setModel(next)
          if (next.installed || !next.downloading) setSettledModel(next)
        })
        .catch(() => {})
    }, MODEL_POLL_MS)
    return () => window.clearInterval(timer)
  }, [host, followingDownload])

  // The cancel button of the delete dialog is the safe default, so it takes the
  // focus as soon as the dialog opens.
  useEffect(() => {
    if (pendingDelete) cancelDeleteRef.current?.focus()
  }, [pendingDelete])

  // Every state change of the recorder can change a row: `recording` when one
  // starts, `idle` when it is sealed and the new meeting exists.
  const recorderState = recording.snapshot.state
  const recorderMeeting = recording.snapshot.meetingId
  useEffect(() => {
    if (!host) return
    void reload()
  }, [host, recorderMeeting, recorderState, reload])

  const canDual = caps?.canCaptureSystem !== false
  const mode = canDual ? chosenMode : 'mic'
  const inputs = devices.filter((device) => device.kind === 'input')
  const outputs = devices.filter((device) => device.kind === 'output')

  const start = async () => {
    setFailure(null)
    setStartOpen(false)
    const now = new Date()
    const title = `${t('meetings.defaultTitle')} ${String(now.getHours()).padStart(2, '0')}:${String(
      now.getMinutes(),
    ).padStart(2, '0')}`
    // An empty device is "whatever the host picks", which is what an unopened
    // panel and a host without a device list both mean.
    const started = await recording.start({
      mode,
      title,
      inputDevice: inputDevice || undefined,
      outputDevice: mode === 'dual' ? outputDevice || undefined : undefined,
    })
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
      // The user asking to stop is not a failure worth a red note.
      if (errorCode(error) !== 'canceled') setFailure(errorCode(error))
    } finally {
      setImporting(false)
    }
  }

  /** The import command returns once the dialog has closed; this only asks. */
  const stopImport = async () => {
    try {
      await cancelImport()
    } catch (error) {
      setFailure(errorCode(error))
    }
  }

  const prepareModel = async () => {
    try {
      setModel(await installModel())
    } catch (error) {
      setFailure(errorCode(error))
    }
  }

  const stopModelDownload = async () => {
    try {
      const next = await cancelModelDownload()
      setModel(next)
      setSettledModel(next)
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

  const confirmDelete = async () => {
    const target = pendingDelete
    if (!target) return
    setPendingDelete(null)
    setFailure(null)
    try {
      await deleteMeeting(target.id)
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
            <>
              <button
                type="button"
                className="mtg-btn mtg-btn-primary"
                onClick={() => void start()}
                disabled={!host || recording.busy}
              >
                <Icon name="mic" size={14} />
                {t('meetings.start')}
              </button>
              <button
                type="button"
                className="mtg-btn"
                onClick={() => setStartOpen((open) => !open)}
                aria-expanded={startOpen}
                aria-controls="mtg-start"
                disabled={!host}
              >
                {t('meetings.devices')}
              </button>
            </>
          )}
          <button
            type="button"
            className="mtg-btn"
            onClick={() => void importFile()}
            disabled={!host || importing}
          >
            {importing ? t('meetings.importing') : t('meetings.import')}
          </button>
          {importing && (
            <button type="button" className="mtg-btn" onClick={() => void stopImport()}>
              {t('meetings.cancel')}
            </button>
          )}
        </div>
      </header>

      {startOpen && !active && (
        <section id="mtg-start" className="mtg-section" aria-label={t('meetings.devices')}>
          <div className="mtg-section-head">
            <span className="mtg-section-title">{t('meetings.devices')}</span>
          </div>
          <div className="mtg-fields">
          <div className="mtg-field">
            <label htmlFor="mtg-mode">{t('meetings.mode')}</label>
            <select
              id="mtg-mode"
              className="mtg-select"
              value={mode}
              onChange={(event) => setChosenMode(event.target.value === 'mic' ? 'mic' : 'dual')}
            >
              {/* No `dual` where the host cannot capture the system track:
                  the option would only produce a failure. */}
              {canDual && <option value="dual">{t('meetings.mode.dual')}</option>}
              <option value="mic">{t('meetings.mode.mic')}</option>
            </select>
          </div>
          <div className="mtg-field">
            <label htmlFor="mtg-input">{t('meetings.input')}</label>
            <select
              id="mtg-input"
              className="mtg-select"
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
          </div>
          {mode === 'dual' && (
            <div className="mtg-field">
              <label htmlFor="mtg-output">{t('meetings.output')}</label>
              <select
                id="mtg-output"
                className="mtg-select"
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
            </div>
          )}
          </div>
          {deviceFailure && (
            <p className="mtg-note mtg-note-error" role="alert" style={{ margin: '0 20px 16px' }}>
              {errorText(t, deviceFailure)}
            </p>
          )}
        </section>
      )}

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

      <section className="mtg-section" aria-label={t('meetings.settings')}>
        <div className="mtg-section-head">
          <span className="mtg-section-title">{t('meetings.settings')}</span>
        </div>
        <div className="mtg-fields">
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
              {!downloadInFlight && model && model.bytes > 0 && (
                <span className="mtg-hint">
                  {t('meetings.modelHint', { size: formatBytes(model.bytes) })}
                </span>
              )}
              {downloadInFlight && model && (
                <>
                  <span
                    className="mtg-progress"
                    role="progressbar"
                    aria-label={t('meetings.model')}
                    aria-valuemin={0}
                    aria-valuemax={100}
                    aria-valuenow={modelPercent}
                  >
                    <span
                      className="mtg-progress-fill"
                      style={{ width: `${modelPercent}%` }}
                    />
                  </span>
                  <span className="mtg-hint">
                    {t('meetings.modelProgress', {
                      percent: modelPercent,
                      size: formatBytes(model.bytes),
                    })}
                  </span>
                  <button
                    type="button"
                    className="mtg-btn mtg-btn-quiet"
                    onClick={() => void stopModelDownload()}
                  >
                    {t('meetings.cancelDownload')}
                  </button>
                </>
              )}
            </span>
          )}
        </div>
        </div>
      </section>

      {loading ? (
        <p className="mtg-note">{t('meetings.loading')}</p>
      ) : page.items.length === 0 ? (
        <section className="mtg-section">
          <div className="mtg-empty">
            <span className="mtg-empty-tile" aria-hidden="true">
              <Icon name="mic" size={20} />
            </span>
            <h2 className="mtg-empty-title">{t('meetings.emptyTitle')}</h2>
            <p className="mtg-empty-copy">{t('meetings.empty')}</p>
          </div>
        </section>
      ) : (
        <section className="mtg-section">
        <ul className="mtg-list">
          {page.items.map((meeting) => {
            const live = meeting.id === recording.snapshot.meetingId && active
            return (
              <li
                key={meeting.id}
                className={`mtg-row${live ? ' mtg-row-live' : ''}`}
                data-meeting={meeting.id}
              >
                <span className="mtg-tile" aria-hidden="true">
                  <Icon name={meeting.source === 'imported' ? 'upload' : 'mic'} size={15} />
                </span>
                <button
                  type="button"
                  className="mtg-row-main"
                  onClick={() => navigate(`/meetings/${meeting.id}`)}
                >
                  <span className="mtg-row-title">{meeting.title || t('meetings.untitled')}</span>
                  <span className="mtg-row-meta">
                    {meeting.source === 'imported' ? t('meetings.source.imported') : t('meetings.source.recorded')}
                    {' · '}
                    {formatWhen(meeting.createdAt)}
                  </span>
                </button>
                <span className="mtg-row-time">{formatDuration(live ? elapsed : meeting.durationMs)}</span>
                <span className="mtg-row-chip">
                  {meeting.activeTranscriptVersion > 0 && (
                    <span className="mtg-badge mtg-badge-quiet">
                      {t('meetings.transcriptBadge', { version: meeting.activeTranscriptVersion })}
                    </span>
                  )}
                </span>
                <span className="mtg-row-state">
                  {/* A meeting that is simply playable needs no badge: saying so
                      on every row is noise. Only the states that need attention
                      get one. */}
                  {(live || meeting.audioState !== 'ready') && (
                    <span
                      className={`mtg-badge${live ? ' mtg-badge-live' : ''}`}
                      title={stateLabel(meeting)}
                    >
                      {live && <span className="mtg-dot" aria-hidden="true" />}
                      {stateShortLabel(meeting, t)}
                    </span>
                  )}
                </span>
                <span className="mtg-row-actions">
                  <button
                    type="button"
                    className="mtg-icon-btn"
                    onClick={() => setPendingDelete(meeting)}
                    disabled={live}
                    aria-label={t('meetings.delete', { title: meeting.title || t('meetings.untitled') })}
                  >
                    <Icon name="trash" size={14} />
                  </button>
                  <button
                    type="button"
                    className="mtg-icon-btn"
                    onClick={() => navigate(`/meetings/${meeting.id}`)}
                    aria-label={t('meetings.open', { title: meeting.title || t('meetings.untitled') })}
                  >
                    <Icon name="chevron" size={14} />
                  </button>
                </span>
              </li>
            )
          })}
        </ul>
        </section>
      )}
      <span hidden data-meetings-total={page.total}>
        {page.total}
      </span>

      {pendingDelete && (
        <div
          className="mtg-backdrop"
          onKeyDown={(event) => {
            if (event.key === 'Escape') setPendingDelete(null)
          }}
        >
          <div
            className="mtg-dialog"
            role="dialog"
            aria-modal="true"
            aria-labelledby="mtg-delete-title"
            aria-describedby="mtg-delete-body"
          >
            <h2 id="mtg-delete-title" className="mtg-dialog-head">
              {t('meetings.delete', {
                title: pendingDelete.title || t('meetings.untitled'),
              })}
            </h2>
            <p id="mtg-delete-body" className="mtg-dialog-body">
              {t('meetings.deleteConfirm')}
            </p>
            <div className="mtg-dialog-actions">
              <button
                ref={cancelDeleteRef}
                type="button"
                className="mtg-btn"
                onClick={() => setPendingDelete(null)}
              >
                {t('meetings.cancel')}
              </button>
              <button
                type="button"
                className="mtg-btn mtg-btn-danger"
                onClick={() => void confirmDelete()}
              >
                {t('meetings.deleteShort')}
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  )
}
