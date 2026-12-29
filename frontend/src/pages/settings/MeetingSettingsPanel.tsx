// 设置 → 会议.
//
// The recorder has three things worth setting, and they are the three that cost
// something: what language it listens for, whether it keeps a core busy while
// the meeting runs, and whether the floating control stays on screen. The model
// list is here for the same reason: each pack shows its own download size and
// licence, and the one matched to the system language is put first.
//
// Everything on this page is real state on the host, not a prototype switch.

import { useCallback, useEffect, useRef, useState } from 'react'
import Icon from '../../shell/Icon'
import { useI18n } from '../../i18n/LanguageProvider'
import {
  cancelModelDownload,
  deleteModel,
  errorCode,
  hasMeetingHost,
  installModel,
  languageSetting,
  livePreview,
  meetingOverlay,
  models,
  selectModel,
  setLanguageSetting,
  setLivePreview,
  setMeetingOverlayPinned,
  type LanguageSetting,
  type ModelCatalog,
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
  const [catalog, setCatalog] = useState<ModelCatalog | null>(null)
  const [overlay, setOverlay] = useState<OverlayView | null>(null)
  const [busy, setBusy] = useState('')
  const [error, setError] = useState('')
  /** The language packs other than the recommended and installed ones. */
  const [showOtherPacks, setShowOtherPacks] = useState(false)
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
      const [nextLanguage, nextPreview, nextCatalog, nextOverlay] = await Promise.all([
        languageSetting(),
        livePreview(),
        models(),
        meetingOverlay(),
      ])
      if (!alive.current) return
      setLanguage(nextLanguage)
      setPreview(nextPreview)
      setCatalog(nextCatalog)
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
  const downloading = Boolean(catalog?.models.some((item) => item.downloading))
  useEffect(() => {
    if (!downloading) return
    const timer = window.setInterval(() => {
      void models().then(
        (next) => {
          if (alive.current) setCatalog(next)
        },
        () => {},
      )
    }, 1500)
    return () => window.clearInterval(timer)
  }, [downloading])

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

  const progressOf = (model: ModelStatus) =>
    model.bytes > 0 ? Math.max(0, Math.min(1, model.bytesOnDisk / model.bytes)) : 0
  const allModels = catalog?.models ?? []
  const installed = allModels.filter((model) => model.installed)
  const recommendedIds = new Set(
    allModels.filter((model) => model.recommended === true).map((model) => model.id),
  )
  const recommendedModels = allModels.filter((model) => recommendedIds.has(model.id))
  const otherTinyAsr = allModels.filter(
    (model) => model.engine === 'tinyasr' && !recommendedIds.has(model.id),
  )
  // A pack with a download on disk stays in the main list so its progress is not
  // folded away; the rest of the language packs sit behind "other languages".
  const shownOtherTinyAsr = otherTinyAsr.filter(
    (model) => model.installed || model.downloading || model.bytesOnDisk > 0,
  )
  const foldedOtherTinyAsr = otherTinyAsr.filter(
    (model) => !(model.installed || model.downloading || model.bytesOnDisk > 0),
  )
  const compatibleModels = allModels.filter(
    (model) => model.engine !== 'tinyasr' && !recommendedIds.has(model.id),
  )
  const primaryModels = [...recommendedModels, ...shownOtherTinyAsr, ...compatibleModels]

  const renderModel = (model: ModelStatus) => {
    const selectedFinal = catalog?.finalModel === model.id
    const selectedLive = catalog?.liveModel === model.id
    const id = `model-${model.id}`
    return (
      <div
        className="msg-model-item"
        key={model.id}
        data-testid={`meeting-model-${model.id}`}
        data-recommended={model.recommended ? 'true' : undefined}
        data-engine={model.engine}
      >
        <div className="msg-row-main">
          <div className="msg-row-title">
            {model.label}
            {model.recommended ? (
              <span className="msg-pill" data-state="recommended">
                {t('settings.meeting.model.recommended')}
              </span>
            ) : null}
            {selectedFinal ? (
              <span className="msg-pill" data-state="ready">
                {t('settings.meeting.model.inUseFinal')}
              </span>
            ) : null}
            {selectedLive ? (
              <span className="msg-pill" data-state="ready">
                {t('settings.meeting.model.inUseLive')}
              </span>
            ) : null}
          </div>
          <div className="msg-row-sub">
            {model.downloading
              ? t('settings.meeting.model.downloading', {
                  done: megabytes(model.bytesOnDisk),
                  total: megabytes(model.bytes),
                })
              : model.bundled
                ? t('settings.meeting.model.bundled', {
                    size: megabytes(model.bytes),
                    license: model.license,
                  })
                : t('settings.meeting.model.sub2', {
                    size: megabytes(model.bytes),
                    license: model.license,
                  })}
          </div>
          {model.downloading ? (
            <div
              className="msg-progress"
              role="progressbar"
              aria-valuemin={0}
              aria-valuemax={100}
              aria-valuenow={Math.round(progressOf(model) * 100)}
              aria-label={model.label}
            >
              <i style={{ width: `${progressOf(model) * 100}%` }} />
            </div>
          ) : null}
          {model.error ? <p className="msg-note is-error">{model.error}</p> : null}
        </div>
        <div className="msg-row-control">
          {model.downloading ? (
            <button
              type="button"
              className="msg-btn"
              disabled={busy === id}
              onClick={() =>
                void run(id, async () => {
                  setCatalog(await cancelModelDownload())
                })
              }
            >
              {t('settings.meeting.model.cancel')}
            </button>
          ) : model.installed ? (
            <>
              {!selectedFinal ? (
                <button
                  type="button"
                  className="msg-btn"
                  data-tone="quiet"
                  disabled={busy === id}
                  onClick={() =>
                    void run(id, async () => {
                      setCatalog(await selectModel('final', model.id))
                      flash(t('settings.meeting.saved'))
                    })
                  }
                >
                  {t('settings.meeting.model.useFinal')}
                </button>
              ) : null}
              {!selectedLive ? (
                <button
                  type="button"
                  className="msg-btn"
                  data-tone="quiet"
                  disabled={busy === id}
                  onClick={() =>
                    void run(id, async () => {
                      setCatalog(await selectModel('live', model.id))
                      flash(t('settings.meeting.saved'))
                    })
                  }
                >
                  {t('settings.meeting.model.useLive')}
                </button>
              ) : null}
              <button
                type="button"
                className="msg-btn"
                data-tone="quiet"
                disabled={busy === id}
                onClick={() =>
                  void run(id, async () => {
                    setCatalog(await deleteModel(model.id))
                    flash(t('settings.meeting.model.deleted'), 'ok')
                  })
                }
              >
                {t('settings.meeting.model.delete')}
              </button>
            </>
          ) : (
            <button
              type="button"
              className="msg-btn"
              data-tone="primary"
              disabled={!model || busy === id || downloading}
              onClick={() =>
                void run(id, async () => {
                  setCatalog(await installModel(model.id))
                })
              }
            >
              <Icon name="download" size={13} />
              {model.bytesOnDisk > 0
                ? t('settings.meeting.model.resume')
                : t('settings.meeting.model.install')}
            </button>
          )}
        </div>
      </div>
    )
  }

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

        {recommendedModels.length > 0 ? (
          <p className="msg-note msg-model-recommended" data-testid="settings-meeting-model-recommended-hint">
            {t('settings.meeting.model.recommendedHint')}
          </p>
        ) : null}

        {(['final', 'live'] as const).map((role) => {
          const current = role === 'final' ? catalog?.finalModel : catalog?.liveModel
          const label = t(role === 'final' ? 'settings.meeting.model.final' : 'settings.meeting.model.live')
          return (
            <div className="msg-row" key={role}>
              <div className="msg-row-main">
                <div className="msg-row-title">{label}</div>
                <div className="msg-row-sub">
                  {role === 'final'
                    ? t('settings.meeting.model.final.sub')
                    : t('settings.meeting.model.live.sub')}
                </div>
              </div>
              <div className="msg-row-control">
                <select
                  className="msg-select"
                  aria-label={label}
                  value={installed.some((model) => model.id === current) ? current ?? '' : ''}
                  disabled={!catalog || busy === `select-${role}` || installed.length === 0}
                  onChange={(event) => {
                    const modelId = event.target.value
                    void run(`select-${role}`, async () => {
                      setCatalog(await selectModel(role, modelId))
                      flash(t('settings.meeting.saved'))
                    })
                  }}
                >
                  {installed.length === 0 ? (
                    <option value="">{t('settings.meeting.model.pick')}</option>
                  ) : (
                    installed.map((model) => (
                      <option key={model.id} value={model.id}>
                        {model.label}
                      </option>
                    ))
                  )}
                </select>
              </div>
            </div>
          )
        })}

        <div className="msg-model-list" data-testid="settings-meeting-model-list">
          {primaryModels.map(renderModel)}
        </div>
        {foldedOtherTinyAsr.length > 0 ? (
          <div className="msg-model-more" data-testid="settings-meeting-model-more">
            <button
              type="button"
              className="msg-btn"
              data-tone="quiet"
              aria-expanded={showOtherPacks}
              aria-controls="settings-meeting-other-packs"
              onClick={() => setShowOtherPacks((open) => !open)}
            >
              {showOtherPacks
                ? t('settings.meeting.model.hideOtherPacks', { count: foldedOtherTinyAsr.length })
                : t('settings.meeting.model.otherPacks', { count: foldedOtherTinyAsr.length })}
            </button>
            {showOtherPacks ? (
              <div
                className="msg-model-list"
                id="settings-meeting-other-packs"
                data-testid="settings-meeting-other-packs"
              >
                {foldedOtherTinyAsr.map(renderModel)}
              </div>
            ) : null}
          </div>
        ) : null}
        {!catalog ? <p className="msg-note">{t('settings.meeting.loading')}</p> : null}
        {catalog && installed.length === 0 ? (
          <p className="msg-note">{t('settings.meeting.model.none')}</p>
        ) : null}
        <p className="msg-note">{t('settings.meeting.model.note')}</p>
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
