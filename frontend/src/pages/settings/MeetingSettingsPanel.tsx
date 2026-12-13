// 设置 → 会议.
//
// The recorder has three things worth setting, and they are the three that cost
// something: what language it listens for, whether it keeps a core busy while
// the meeting runs, and whether the floating control stays on screen. The model
// is here for the same reason — it is 264 MB that has to be fetched once, and
// until now nothing in the UI said so; the first time a user learned about it
// was a failed transcription.
//
// Everything on this page is real state on the host, not a prototype switch.

import { useCallback, useEffect, useRef, useState } from 'react'
import Icon from '../../shell/Icon'
import { useI18n } from '../../i18n/LanguageProvider'
import {
  cancelModelDownload,
  errorCode,
  hasMeetingHost,
  installModel,
  languageSetting,
  livePreview,
  meetingOverlay,
  modelStatus,
  setLanguageSetting,
  setLivePreview,
  setMeetingOverlayPinned,
  type LanguageSetting,
  type ModelStatus,
  type OverlayView,
} from '../../meetings/client'
import './meetingsSettings.css'

const LANGUAGES = [
  { id: 'system', key: 'settings.meeting.language.system' },
  { id: 'auto', key: 'settings.meeting.language.auto' },
  { id: 'zh', key: 'settings.meeting.language.zh' },
  { id: 'en', key: 'settings.meeting.language.en' },
] as const

function megabytes(bytes: number): string {
  return `${(bytes / (1024 * 1024)).toFixed(0)} MB`
}

export default function MeetingSettingsPanel() {
  const { t } = useI18n()
  const host = hasMeetingHost()
  const [language, setLanguage] = useState<LanguageSetting | null>(null)
  const [preview, setPreview] = useState<boolean | null>(null)
  const [model, setModel] = useState<ModelStatus | null>(null)
  const [overlay, setOverlay] = useState<OverlayView | null>(null)
  const [busy, setBusy] = useState('')
  const [error, setError] = useState('')
  /** A result that is not a failure: `saved` for a stored setting, `ok` for a
   *  model that finished downloading or verifying. Kept apart so a save and a
   *  model job do not read as the same event. */
  const [notice, setNotice] = useState<{ text: string; kind: 'saved' | 'ok' } | null>(null)

  const alive = useRef(true)
  useEffect(() => {
    alive.current = true
    return () => {
      alive.current = false
    }
  }, [])

  const load = useCallback(async () => {
    if (!host) return
    try {
      const [nextLanguage, nextPreview, nextModel, nextOverlay] = await Promise.all([
        languageSetting(),
        livePreview(),
        modelStatus(),
        meetingOverlay(),
      ])
      if (!alive.current) return
      setLanguage(nextLanguage)
      setPreview(nextPreview)
      setModel(nextModel)
      setOverlay(nextOverlay)
      setError('')
    } catch (failure) {
      if (alive.current) setError(t('settings.meeting.unavailable'))
    }
  }, [host, t])

  useEffect(() => {
    void load()
  }, [load])

  // A download reports how much landed on disk, so the bar is polled rather
  // than guessed. It stops on its own when the host says it is done.
  useEffect(() => {
    if (!model?.downloading) return
    const timer = window.setInterval(() => {
      void modelStatus().then(
        (next) => {
          if (alive.current) setModel(next)
        },
        () => {},
      )
    }, 1500)
    return () => window.clearInterval(timer)
  }, [model?.downloading])

  const flash = (message: string, kind: 'saved' | 'ok' = 'saved') => {
    setNotice({ text: message, kind })
    window.setTimeout(() => {
      if (alive.current) setNotice(null)
    }, 2600)
  }

  const run = async (id: string, work: () => Promise<void>) => {
    setBusy(id)
    setError('')
    try {
      await work()
    } catch (failure) {
      const code = errorCode(failure)
      setError(code === 'canceled' ? '' : t('settings.meeting.failed', { code }))
    } finally {
      if (alive.current) setBusy('')
    }
  }

  if (!host) {
    return (
      <div className="st-empty" data-testid="settings-meeting-unavailable">
        <Icon name="mic" size={20} />
        <p>{t('settings.meeting.unavailable')}</p>
      </div>
    )
  }

  const progress =
    model && model.bytes > 0
      ? Math.max(0, Math.min(1, model.bytesOnDisk / model.bytes))
      : 0

  return (
    <div className="st-stack" data-testid="settings-meeting">
      {notice ? (
        <div className="st-notice-bar" role="status" data-testid="settings-meeting-notice" data-kind={notice.kind}>
          {notice.text}
        </div>
      ) : null}
      {error ? (
        <div className="st-notice-bar is-error" role="alert" data-testid="settings-meeting-error">
          {error}
        </div>
      ) : null}

      <section className="msg-card" data-testid="settings-meeting-transcription">
        <header>
          <h3>{t('settings.meeting.transcription.title')}</h3>
          <span>{t('settings.meeting.transcription.sub')}</span>
        </header>

        <div className="msg-row">
          <div className="msg-row-main">
            <div className="msg-row-title">{t('settings.meeting.language.title')}</div>
            <div className="msg-row-sub">
              {language
                ? t('settings.meeting.language.sub', {
                    system: language.system || '—',
                    effective: language.effective || '—',
                  })
                : t('settings.meeting.loading')}
            </div>
          </div>
          <div className="msg-row-control">
            <select
              className="msg-select"
              aria-label={t('settings.meeting.language.title')}
              value={language?.setting ?? 'system'}
              disabled={!language || busy === 'language'}
              onChange={(event) => {
                const next = event.target.value
                void run('language', async () => {
                  setLanguage(await setLanguageSetting(next))
                  flash(t('settings.meeting.saved'))
                })
              }}
            >
              {LANGUAGES.map((entry) => (
                <option key={entry.id} value={entry.id}>
                  {t(entry.key)}
                </option>
              ))}
            </select>
          </div>
        </div>

        <div className="msg-row">
          <div className="msg-row-main">
            <div className="msg-row-title">{t('settings.meeting.preview.title')}</div>
            <div className="msg-row-sub">{t('settings.meeting.preview.sub')}</div>
          </div>
          <div className="msg-row-control">
            <button
              type="button"
              className="st-switch"
              role="switch"
              aria-checked={preview ?? false}
              aria-label={t('settings.meeting.preview.title')}
              disabled={preview === null || busy === 'preview'}
              onClick={() => {
                const next = !(preview ?? false)
                void run('preview', async () => {
                  setPreview(await setLivePreview(next))
                  flash(t('settings.meeting.saved'))
                })
              }}
            >
              <span />
            </button>
          </div>
        </div>

        <p className="msg-note">{t('settings.meeting.preview.note')}</p>
      </section>

      <section className="msg-card" data-testid="settings-meeting-model">
        <header>
          <h3>{t('settings.meeting.model.title')}</h3>
          <span>{t('settings.meeting.model.sub')}</span>
        </header>

        <div className="msg-row">
          <div className="msg-row-main">
            <div className="msg-row-title">{model?.label ?? t('settings.meeting.loading')}</div>
            <div className="msg-row-sub">
              {model
                ? model.bundled
                  ? t('settings.meeting.model.bundled', {
                      size: megabytes(model.bytes),
                      license: model.license,
                    })
                  : model.downloading
                  ? t('settings.meeting.model.downloading', {
                      done: megabytes(model.bytesOnDisk),
                      total: megabytes(model.bytes),
                    })
                  : t('settings.meeting.model.sub2', {
                      size: megabytes(model.bytes),
                      license: model.license,
                    })
                : t('settings.meeting.loading')}
            </div>
          </div>
          {/* One statement of readiness, in the control column: it used to be
              said twice (a pill beside the name and another beside the state),
              which read as two different facts. */}
          <div className="msg-row-control">
            {model?.downloading ? (
              <button
                type="button"
                className="msg-btn"
                disabled={busy === 'model'}
                onClick={() =>
                  void run('model', async () => {
                    setModel(await cancelModelDownload())
                  })
                }
              >
                {t('settings.meeting.model.cancel')}
              </button>
            ) : model?.installed ? (
              <>
                <span className="msg-pill" data-state="ready">
                  {t('settings.meeting.model.ready')}
                </span>
                {/* Shipped with the app: nothing to fetch, nothing to verify. */}
                {model.bundled ? null : (
                  <button
                    type="button"
                    className="msg-btn"
                    data-tone="quiet"
                    disabled={busy === 'model'}
                    onClick={() =>
                      void run('model', async () => {
                        setModel(await installModel())
                        flash(t('settings.meeting.model.done'), 'ok')
                      })
                    }
                  >
                    {t('settings.meeting.model.verify')}
                  </button>
                )}
              </>
            ) : (
              <button
                type="button"
                className="msg-btn"
                data-tone="primary"
                disabled={!model || busy === 'model'}
                onClick={() =>
                  void run('model', async () => {
                    setModel(await installModel())
                    flash(t('settings.meeting.model.done'), 'ok')
                  })
                }
              >
                <Icon name="download" size={13} />
                {t('settings.meeting.model.install')}
              </button>
            )}
          </div>
        </div>

        {model?.downloading ? (
          <div
            className="msg-progress"
            role="progressbar"
            aria-valuemin={0}
            aria-valuemax={100}
            aria-valuenow={Math.round(progress * 100)}
            aria-label={t('settings.meeting.model.sub')}
          >
            <i style={{ width: `${progress * 100}%` }} />
          </div>
        ) : null}

        {model?.error ? <p className="msg-note is-error">{model.error}</p> : null}
      </section>

      <section className="msg-card" data-testid="settings-meeting-overlay">
        <header>
          <h3>{t('settings.meeting.overlay.title')}</h3>
          <span>{t('settings.meeting.overlay.sub')}</span>
        </header>

        <div className="msg-row">
          <div className="msg-row-main">
            <div className="msg-row-title">{t('settings.meeting.overlay.pinned')}</div>
            <div className="msg-row-sub">{t('settings.meeting.overlay.pinnedSub')}</div>
          </div>
          <div className="msg-row-control">
            <button
              type="button"
              className="st-switch"
              role="switch"
              aria-checked={overlay?.pinned ?? false}
              aria-label={t('settings.meeting.overlay.pinned')}
              disabled={!overlay || busy === 'overlay'}
              onClick={() => {
                const next = !(overlay?.pinned ?? false)
                void run('overlay', async () => {
                  setOverlay(await setMeetingOverlayPinned(next))
                  flash(t('settings.meeting.saved'))
                })
              }}
            >
              <span />
            </button>
          </div>
        </div>

        <p className="msg-note">{t('settings.meeting.overlay.note')}</p>
      </section>
    </div>
  )
}
