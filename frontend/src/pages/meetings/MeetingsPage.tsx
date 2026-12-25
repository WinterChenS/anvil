// The archive: meetings that exist, with search, import and delete.
//
// Recording lives on its own screen (`RecordPage`); this page is only about what
// has already been captured, so nothing here can start or stop a recording.

import { useCallback, useEffect, useRef, useState } from 'react'
import { Link, useNavigate } from 'react-router-dom'
import { useI18n } from '../../i18n/LanguageProvider'
import type { MessageKey } from '../../i18n/catalogue'
import Icon from '../../shell/Icon'
import {
  cancelImport,
  deleteMeeting,
  errorCode,
  formatDuration,
  hasMeetingHost,
  importMeeting,
  listMeetings,
  pickAudio,
  type Meeting,
} from '../../meetings/client'
import './meetings.css'
import { meetingDisplayTitle } from './title'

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
  permission_unavailable: 'meetings.error.permissionUnavailable',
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
  internal: 'meetings.error.internal',
  vad_unavailable: 'meetings.error.vad',
  vad_failed: 'meetings.error.vadFailed',
}

/** The full sentence for a state, used as the badge's `title`. */
function stateLabel(meeting: Meeting, t: (key: MessageKey) => string): string {
  const key = AUDIO_STATE_KEYS[meeting.audioState]
  return key ? t(key) : meeting.audioState
}

/**
 * The badge text: the sentence when it fits a pill, the short word otherwise.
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

/** `12-09 18:40` — enough to recognise a meeting, without a locale library. */
export function formatWhen(iso: string): string {
  const at = new Date(iso)
  if (Number.isNaN(at.getTime())) return iso
  const pad = (value: number) => String(value).padStart(2, '0')
  return `${pad(at.getMonth() + 1)}-${pad(at.getDate())} ${pad(at.getHours())}:${pad(at.getMinutes())}`
}

/**
 * What the reader left behind when an archive turned into a meeting.
 *
 * A module-level cache rather than storage: it lives as long as the window, and
 * the host's files are the only thing this app persists on purpose. Coming back
 * to the archive from a meeting is the same view it was, not a fresh list.
 */
const archiveMemory: { query: string; scrollTop: number } = { query: '', scrollTop: 0 }

/** Forget what the archive remembered: a test window starts like a new one. */
export function resetArchiveMemory() {
  archiveMemory.query = ''
  archiveMemory.scrollTop = 0
}

export default function MeetingsPage() {
  const { t } = useI18n()
  const navigate = useNavigate()
  const host = hasMeetingHost()

  const rootRef = useRef<HTMLDivElement | null>(null)
  const [page, setPage] = useState<{ items: Meeting[]; total: number }>({ items: [], total: 0 })
  const [query, setQuery] = useState(() => archiveMemory.query)
  const [importing, setImporting] = useState(false)
  const [failure, setFailure] = useState<string | null>(null)
  const [loading, setLoading] = useState(host)
  const [pendingDelete, setPendingDelete] = useState<Meeting | null>(null)
  const cancelDelete = useRef<HTMLButtonElement>(null)

  const reload = useCallback(async () => {
    if (!host) return
    try {
      setPage(await listMeetings())
      setFailure(null)
    } catch (error) {
      setFailure(errorCode(error))
    } finally {
      setLoading(false)
    }
  }, [host])

  useEffect(() => {
    void reload()
  }, [reload])

  useEffect(() => {
    if (!pendingDelete) return
    cancelDelete.current?.focus()
  }, [pendingDelete])

  // The archive scrolls inside the shell's page element, not inside this list:
  // that element is the one that moves, so that is the one to remember.
  useEffect(() => {
    const pageElement = rootRef.current?.closest('.page') as HTMLElement | null
    if (!pageElement) return
    const save = () => {
      archiveMemory.scrollTop = pageElement.scrollTop
    }
    pageElement.addEventListener('scroll', save, { passive: true })
    return () => pageElement.removeEventListener('scroll', save)
  }, [])

  // Restored once the rows exist: scrolling a list that is still empty lands at
  // zero, and the position would be lost in a way that looks like forgetting.
  const restored = useRef(false)
  useEffect(() => {
    if (restored.current || loading) return
    restored.current = true
    const pageElement = rootRef.current?.closest('.page') as HTMLElement | null
    if (pageElement) pageElement.scrollTop = archiveMemory.scrollTop
  }, [loading])

  useEffect(() => {
    archiveMemory.query = query
  }, [query])

  // The dialog comes first and shows nothing on the page: browsing is not work
  // the app is doing. Progress appears only once a path comes back.
  const importFile = async () => {
    setFailure(null)
    if (!host) return
    let path: string | null = null
    try {
      path = await pickAudio()
    } catch (error) {
      setFailure(errorCode(error))
      return
    }
    if (!path) return

    setImporting(true)
    try {
      const meeting = await importMeeting(path)
      navigate(`/meetings/${meeting.id}`)
      await reload()
    } catch (error) {
      const code = errorCode(error)
      // Cancelling an import is not a failure.
      if (code !== 'canceled') setFailure(code)
    } finally {
      setImporting(false)
    }
  }

  const remove = async (meeting: Meeting) => {
    setPendingDelete(null)
    try {
      await deleteMeeting(meeting.id)
      await reload()
    } catch (error) {
      setFailure(errorCode(error))
    }
  }

  const needle = query.trim().toLowerCase()
  const rows = page.items.filter((meeting) =>
    needle === '' ? true : meetingDisplayTitle(meeting.title, t).toLowerCase().includes(needle),
  )

  return (
    <div className="mtg-page" ref={rootRef}>
      <header className="mtg-head">
        <div>
          <h1>{t('meetings.history')}</h1>
          <p className="mtg-sub">{t('meetings.historyIntro')}</p>
        </div>
        <div className="mtg-head-actions">
          <button
            type="button"
            className="mtg-btn"
            onClick={() => void importFile()}
            disabled={!host || importing}
            aria-busy={importing}
          >
            {importing ? <span className="mtg-spinner" aria-hidden="true" /> : <Icon name="upload" size={14} />}
            {importing ? t('meetings.importing') : t('meetings.import')}
          </button>
          <Link className="mtg-btn mtg-btn-primary" to="/meetings">
            <Icon name="mic" size={14} />
            {t('meetings.newRecord')}
          </Link>
        </div>
      </header>

      {!host && <p className="mtg-note">{t('meetings.noHost')}</p>}
      {failure && (
        <p className="mtg-note mtg-note-error" role="alert">
          {errorText(t, failure)}
        </p>
      )}

      {/* Import is one long call: the picker, then a decode and a copy that can
          take a while on a long recording. It has no percentage to report, so it
          reports that it is working, and offers the one useful action. */}
      {importing && (
        <div className="mtg-importing" role="status" aria-live="polite">
          <span className="mtg-spinner" aria-hidden="true" />
          <div className="mtg-importing-copy">
            <strong>{t('meetings.importing')}</strong>
            <span>{t('meetings.importingHint')}</span>
          </div>
          <span className="mtg-importing-bar" aria-hidden="true">
            <i />
          </span>
          <button type="button" className="mtg-btn mtg-btn-quiet" onClick={() => void cancelImport()}>
            {t('meetings.cancel')}
          </button>
        </div>
      )}

      <section className="mtg-section">
        <div className="mtg-section-head">
          <span className="mtg-section-title">{t('meetings.archive')}</span>
          <span className="mtg-spacer" />
          <input
            className="mtg-search"
            type="search"
            value={query}
            onChange={(event) => setQuery(event.target.value)}
            placeholder={t('meetings.searchPlaceholder')}
            aria-label={t('meetings.searchPlaceholder')}
          />
        </div>

        {loading ? (
          <p className="mtg-note">{t('meetings.loading')}</p>
        ) : rows.length === 0 ? (
          <div className="mtg-empty">
            <span className="mtg-empty-tile" aria-hidden="true">
              <Icon name="mic" size={20} />
            </span>
            <h2 className="mtg-empty-title">
              {needle === '' ? t('meetings.emptyTitle') : t('meetings.noMatch')}
            </h2>
            <p className="mtg-empty-copy">
              {needle === '' ? t('meetings.empty') : t('meetings.noMatchInfo')}
            </p>
          </div>
        ) : (
          <ul className="mtg-list">
            {rows.map((meeting) => (
              <li key={meeting.id} className="mtg-row" data-meeting={meeting.id}>
                <span className="mtg-tile" aria-hidden="true">
                  <Icon name={meeting.source === 'imported' ? 'upload' : 'mic'} size={15} />
                </span>
                <button
                  type="button"
                  className="mtg-row-main"
                  onClick={() => navigate(`/meetings/${meeting.id}`)}
                >
                  <span className="mtg-row-title">{meetingDisplayTitle(meeting.title, t)}</span>
                  <span className="mtg-row-meta">
                    {meeting.source === 'imported'
                      ? t('meetings.source.imported')
                      : t('meetings.source.recorded')}
                    {' · '}
                    {formatWhen(meeting.createdAt)}
                  </span>
                </button>
                <span className="mtg-row-time">{formatDuration(meeting.durationMs)}</span>
                <span className="mtg-row-chip">
                  {meeting.activeTranscriptVersion > 0 && (
                    <span className="mtg-badge mtg-badge-quiet">
                      {t('meetings.transcriptBadge', { version: meeting.activeTranscriptVersion })}
                    </span>
                  )}
                </span>
                <span className="mtg-row-state">
                  {meeting.audioState !== 'ready' && (
                    <span className="mtg-badge" title={stateLabel(meeting, t)}>
                      {stateShortLabel(meeting, t)}
                    </span>
                  )}
                </span>
                <span className="mtg-row-actions">
                  <button
                    type="button"
                    className="mtg-icon-btn"
                    onClick={() => setPendingDelete(meeting)}
                    aria-label={t('meetings.delete', {
                      title: meetingDisplayTitle(meeting.title, t),
                    })}
                  >
                    <Icon name="trash" size={14} />
                  </button>
                  <button
                    type="button"
                    className="mtg-icon-btn"
                    onClick={() => navigate(`/meetings/${meeting.id}`)}
                    aria-label={t('meetings.open', {
                      title: meetingDisplayTitle(meeting.title, t),
                    })}
                  >
                    <Icon name="chevron" size={14} />
                  </button>
                </span>
              </li>
            ))}
          </ul>
        )}
      </section>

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
                title: meetingDisplayTitle(pendingDelete.title, t),
              })}
            </h2>
            <p id="mtg-delete-body" className="mtg-dialog-body">
              {t('meetings.deleteConfirm')}
            </p>
            <div className="mtg-dialog-actions">
              <button
                ref={cancelDelete}
                type="button"
                className="mtg-btn"
                onClick={() => setPendingDelete(null)}
              >
                {t('meetings.cancel')}
              </button>
              <button
                type="button"
                className="mtg-btn mtg-btn-danger"
                onClick={() => void remove(pendingDelete)}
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
