// A scheduled-task attachment card that expands into an inline detail/edit
// panel instead of navigating to `/schedules`. The card is rendered from the
// attachment snapshot until the real host record is read; after expansion the
// panel always fetches `schedule_overview`, saves through `schedule_save` with
// every host-owned field preserved, and toggles through `schedule_toggle`.

import { useId, useMemo } from 'react'
import type { Language, MessageKey } from '../../i18n/catalogue'
import Icon from '../../shell/Icon'
import { formatNextRun, nextRunAfter, parseCron } from '../schedules/cron'
import { utcOffsetMinutes, type ScheduleRecord } from '../schedules/client'
import type { SuperbotScheduleAttachment } from './client'
import type { ScheduleInlineController } from './scheduleInline'

type Translate = (key: MessageKey, params?: Record<string, string | number>) => string

const PERMISSION_KEYS: Record<string, MessageKey> = {
  readonly: 'schedules.permission.readonly',
  medium: 'schedules.permission.medium',
  high: 'schedules.permission.high',
  full: 'schedules.permission.full',
  builtin: 'schedules.permission.builtin',
}

const OUTPUT_KEYS: Record<string, MessageKey> = {
  library: 'schedules.form.output.library',
  inline: 'schedules.form.output.inline',
  mail: 'schedules.form.output.mail',
  im: 'schedules.form.output.im',
}

export interface ScheduleAttachmentCardProps {
  attachment: SuperbotScheduleAttachment
  controller: ScheduleInlineController
  language: Language
  t: Translate
}

function formatAttachmentRunAt(stamp: string | undefined, language: Language): string {
  if (!stamp) return ''
  const time = Date.parse(stamp)
  if (!Number.isFinite(time)) return stamp
  return new Intl.DateTimeFormat(language, {
    month: 'numeric',
    day: 'numeric',
    hour: '2-digit',
    minute: '2-digit',
  }).format(new Date(time))
}

function agentFact(record: ScheduleRecord): string {
  const name = record.agentName.trim()
  const id = record.agentId.trim()
  if (name && id && name !== id) return `${name} · ${id}`
  return name || id || '—'
}

function modelFact(record: ScheduleRecord): string {
  const runtime = record.runtimeId.trim()
  const model = record.model.trim()
  if (runtime && model) return `${runtime}/${model}`
  return model || runtime || '—'
}

function permissionFact(record: ScheduleRecord, t: Translate): string {
  const raw = record.permission.trim()
  const key = PERMISSION_KEYS[raw.toLowerCase()]
  return key ? t(key) : raw || '—'
}

function outputFact(record: ScheduleRecord, t: Translate): string {
  const raw = record.outputTarget.trim()
  const key = OUTPUT_KEYS[raw.toLowerCase()]
  return key ? t(key) : raw || '—'
}

function RunFact({
  label,
  stamp,
  language,
  testId,
}: {
  label: string
  stamp: string
  language: Language
  testId: string
}) {
  const formatted = formatAttachmentRunAt(stamp, language)
  return (
    <div className="sb-attach-schedule-fact" data-testid={testId}>
      <dt>{label}</dt>
      <dd>
        {stamp ? (
          <time dateTime={stamp} title={stamp}>
            {formatted || stamp}
          </time>
        ) : (
          '—'
        )}
      </dd>
    </div>
  )
}

export default function ScheduleAttachmentCard({
  attachment,
  controller,
  language,
  t,
}: ScheduleAttachmentCardProps) {
  const scheduleId = attachment.scheduleId
  const uid = useId()
  const panelId = `${uid}-schedule-panel`
  const nameId = `${uid}-schedule-name`
  const cronId = `${uid}-schedule-cron`
  const cronHintId = `${uid}-schedule-cron-hint`
  const timeZoneId = `${uid}-schedule-timezone`
  const promptId = `${uid}-schedule-prompt`

  const state = controller.states[scheduleId]
  const record = state?.record ?? null
  const expanded = state?.expanded === true
  const busy = Boolean(state?.saving || state?.toggling)
  const ready = state?.load === 'ready' && record ? state : null
  const draft =
    state?.draft ??
    ({ name: '', cron: '', timeZone: '', prompt: '' } as const)

  const effectiveName = record ? record.name : attachment.name
  const effectiveCron = record ? record.cron : attachment.cron
  const effectiveNextRunAt = record ? record.nextRunAt : attachment.nextRunAt
  const effectiveDetail = record ? record.timeZone : attachment.detail

  const summaryParts: string[] = []
  if (effectiveCron) {
    summaryParts.push(t('superbot.attachment.schedule.cron', { cron: effectiveCron }))
  }
  if (effectiveNextRunAt) {
    const when = formatAttachmentRunAt(effectiveNextRunAt, language)
    if (when) summaryParts.push(t('superbot.attachment.schedule.next', { time: when }))
  }
  if (effectiveDetail) summaryParts.push(effectiveDetail)

  const cronEnabled = record?.enabled ?? true
  const cronStatus = useMemo(() => {
    const parsed = parseCron(draft.cron)
    if (!parsed) return { kind: 'invalid' as const }
    if (!cronEnabled) return { kind: 'paused' as const }
    const next = nextRunAfter(parsed, new Date(), utcOffsetMinutes())
    return next ? { kind: 'next' as const, next } : { kind: 'none' as const }
  }, [draft.cron, cronEnabled])
  const cronHint = (() => {
    const prefix = t('schedules.form.cronHint')
    if (cronStatus.kind === 'invalid') {
      return t('schedules.form.cronHintInvalid', { prefix })
    }
    if (cronStatus.kind === 'paused') {
      return t('schedules.form.cronHintPaused', { prefix })
    }
    if (cronStatus.kind === 'none') {
      return t('schedules.form.cronHintNoMatch', { prefix })
    }
    return t('schedules.form.cronHintNext', {
      prefix,
      time: formatNextRun(cronStatus.next, language),
    })
  })()

  const loading = !state || state.load === 'idle' || state.load === 'loading'
  const loadError = state?.load === 'error' ? state.loadError : ''

  return (
    <article
      className={`sb-attach sb-attach-schedule${expanded ? ' is-expanded' : ''}`}
      data-kind="schedule"
      data-testid={`superbot-attachment-schedule-${scheduleId}`}
      data-expanded={expanded ? 'true' : 'false'}
      data-enabled={record ? (record.enabled ? 'true' : 'false') : 'unknown'}
    >
      <header className="sb-attach-schedule-head">
        <span className="sb-attach-schedule-icon" aria-hidden="true">
          <Icon name="calendar" size={20} />
          <span className="sb-attach-schedule-badge">
            <Icon name="clock" size={9} />
          </span>
        </span>
        <div className="sb-attach-schedule-copy">
          <span className="sb-attach-schedule-meta">
            <span className="sb-attach-schedule-label">
              {t('superbot.attachment.schedule.label')}
            </span>
            {record ? (
              <span
                className={`sb-attach-schedule-state${record.enabled ? ' is-enabled' : ''}`}
                data-testid={`superbot-attachment-schedule-state-${scheduleId}`}
              >
                {t(record.enabled ? 'schedules.state.enabled' : 'schedules.state.paused')}
              </span>
            ) : null}
          </span>
          <h4 title={effectiveName}>{effectiveName}</h4>
        </div>
      </header>
      {summaryParts.length > 0 ? (
        <p className="sb-attach-schedule-desc">{summaryParts.join(' · ')}</p>
      ) : null}
      <button
        type="button"
        className="sb-btn sb-btn-primary sb-attach-schedule-view"
        data-testid={`superbot-attachment-schedule-view-${scheduleId}`}
        aria-expanded={expanded}
        aria-controls={panelId}
        disabled={busy}
        onClick={() => controller.toggle(scheduleId)}
      >
        {expanded
          ? t('superbot.attachment.schedule.collapse')
          : t('superbot.attachment.schedule.view')}
      </button>
      {expanded ? (
        <section
          id={panelId}
          className="sb-attach-schedule-panel"
          data-testid={`superbot-attachment-schedule-panel-${scheduleId}`}
          data-load={state?.load ?? 'idle'}
          data-busy={busy ? 'true' : 'false'}
          aria-label={t('schedules.dialog.editTitle')}
        >
          {loading ? (
            <p
              className="sb-attach-schedule-loading"
              role="status"
              data-testid={`superbot-attachment-schedule-loading-${scheduleId}`}
            >
              {t('superbot.attachment.schedule.loading')}
            </p>
          ) : null}
          {loadError ? (
            <div
              className="sb-attach-schedule-load-error"
              role="alert"
              data-testid={`superbot-attachment-schedule-load-error-${scheduleId}`}
            >
              <span>{loadError}</span>
              <button
                type="button"
                className="sb-btn sb-btn-sm"
                data-testid={`superbot-attachment-schedule-retry-${scheduleId}`}
                disabled={busy}
                onClick={() => controller.retry(scheduleId)}
              >
                {t('superbot.retry')}
              </button>
            </div>
          ) : null}
          {ready && record ? (
            <>
              <dl
                className="sb-attach-schedule-facts"
                data-testid={`superbot-attachment-schedule-facts-${scheduleId}`}
              >
                <div
                  className="sb-attach-schedule-fact"
                  data-testid={`superbot-attachment-schedule-fact-agent-${scheduleId}`}
                >
                  <dt>{t('schedules.detail.agent')}</dt>
                  <dd title={record.agentId}>{agentFact(record)}</dd>
                </div>
                <div
                  className="sb-attach-schedule-fact"
                  data-testid={`superbot-attachment-schedule-fact-model-${scheduleId}`}
                >
                  <dt>{t('schedules.detail.model')}</dt>
                  <dd title={`${record.runtimeId}/${record.model}`}>{modelFact(record)}</dd>
                </div>
                <div
                  className="sb-attach-schedule-fact"
                  data-testid={`superbot-attachment-schedule-fact-permission-${scheduleId}`}
                >
                  <dt>{t('schedules.detail.permission')}</dt>
                  <dd data-value={record.permission}>{permissionFact(record, t)}</dd>
                </div>
                <div
                  className="sb-attach-schedule-fact"
                  data-testid={`superbot-attachment-schedule-fact-output-${scheduleId}`}
                >
                  <dt>{t('schedules.detail.output')}</dt>
                  <dd data-value={record.outputTarget}>{outputFact(record, t)}</dd>
                </div>
                {record.channelId?.trim() ? (
                  <div
                    className="sb-attach-schedule-fact"
                    data-testid={`superbot-attachment-schedule-fact-channel-${scheduleId}`}
                  >
                    <dt>{t('schedules.detail.channel')}</dt>
                    <dd>
                      <code>{record.channelId}</code>
                    </dd>
                  </div>
                ) : null}
                {record.channelPeerKey?.trim() ? (
                  <div
                    className="sb-attach-schedule-fact"
                    data-testid={`superbot-attachment-schedule-fact-recipient-${scheduleId}`}
                  >
                    <dt>{t('schedules.detail.recipient')}</dt>
                    <dd>
                      <code>{record.channelPeerKey}</code>
                    </dd>
                  </div>
                ) : null}
                {record.notifyChannelId?.trim() ? (
                  <div
                    className="sb-attach-schedule-fact"
                    data-testid={`superbot-attachment-schedule-fact-notify-channel-${scheduleId}`}
                  >
                    <dt>{t('schedules.detail.notifyChannel')}</dt>
                    <dd>
                      <code>{record.notifyChannelId}</code>
                    </dd>
                  </div>
                ) : null}
                {record.notifyChannelPeerKey?.trim() ? (
                  <div
                    className="sb-attach-schedule-fact"
                    data-testid={`superbot-attachment-schedule-fact-notify-recipient-${scheduleId}`}
                  >
                    <dt>{t('schedules.detail.notifyRecipient')}</dt>
                    <dd>
                      <code>{record.notifyChannelPeerKey}</code>
                    </dd>
                  </div>
                ) : null}
                <RunFact
                  label={t('superbot.attachment.schedule.nextRun')}
                  stamp={record.nextRunAt}
                  language={language}
                  testId={`superbot-attachment-schedule-fact-next-run-${scheduleId}`}
                />
                <RunFact
                  label={t('schedules.table.lastRun')}
                  stamp={record.lastRunAt}
                  language={language}
                  testId={`superbot-attachment-schedule-fact-last-run-${scheduleId}`}
                />
                <div
                  className="sb-attach-schedule-fact"
                  data-testid={`superbot-attachment-schedule-fact-last-status-${scheduleId}`}
                >
                  <dt>{t('superbot.attachment.schedule.lastStatus')}</dt>
                  <dd>{record.lastStatus.trim() || '—'}</dd>
                </div>
                <div
                  className="sb-attach-schedule-fact"
                  data-testid={`superbot-attachment-schedule-fact-id-${scheduleId}`}
                >
                  <dt>{t('superbot.attachment.schedule.scheduleId')}</dt>
                  <dd>
                    <code>{record.id}</code>
                  </dd>
                </div>
              </dl>

              <div
                className="sb-attach-schedule-editor"
                data-testid={`superbot-attachment-schedule-editor-${scheduleId}`}
              >
                <div className="sb-attach-schedule-grid">
                  <label className="sb-attach-schedule-field" htmlFor={nameId}>
                    <span>{t('schedules.form.name')}</span>
                    <input
                      id={nameId}
                      type="text"
                      className="sb-input"
                      data-testid={`superbot-attachment-schedule-name-${scheduleId}`}
                      value={ready.draft.name}
                      placeholder={t('schedules.form.namePlaceholder')}
                      disabled={busy}
                      onChange={(event) =>
                        controller.setDraftField(scheduleId, 'name', event.target.value)
                      }
                    />
                  </label>
                  <div className="sb-attach-schedule-field">
                    <label htmlFor={cronId}>
                      <span>{t('schedules.form.cron')}</span>
                    </label>
                    <input
                      id={cronId}
                      type="text"
                      className="sb-input sb-attach-schedule-mono"
                      data-testid={`superbot-attachment-schedule-cron-${scheduleId}`}
                      value={ready.draft.cron}
                      aria-describedby={cronHintId}
                      disabled={busy}
                      onChange={(event) =>
                        controller.setDraftField(scheduleId, 'cron', event.target.value)
                      }
                    />
                    <small
                      id={cronHintId}
                      className="sb-attach-schedule-hint"
                      data-testid={`superbot-attachment-schedule-cron-hint-${scheduleId}`}
                    >
                      {cronHint}
                    </small>
                  </div>
                  <label className="sb-attach-schedule-field" htmlFor={timeZoneId}>
                    <span>{t('schedules.form.timezone')}</span>
                    <input
                      id={timeZoneId}
                      type="text"
                      className="sb-input sb-attach-schedule-mono"
                      data-testid={`superbot-attachment-schedule-timezone-${scheduleId}`}
                      value={ready.draft.timeZone}
                      disabled={busy}
                      onChange={(event) =>
                        controller.setDraftField(scheduleId, 'timeZone', event.target.value)
                      }
                    />
                  </label>
                  <label
                    className="sb-attach-schedule-field sb-attach-schedule-field-wide"
                    htmlFor={promptId}
                  >
                    <span>{t('schedules.form.prompt')}</span>
                    <textarea
                      id={promptId}
                      className="sb-attach-schedule-textarea"
                      rows={3}
                      data-testid={`superbot-attachment-schedule-prompt-${scheduleId}`}
                      value={ready.draft.prompt}
                      placeholder={t('schedules.form.promptPlaceholder')}
                      disabled={busy}
                      onChange={(event) =>
                        controller.setDraftField(scheduleId, 'prompt', event.target.value)
                      }
                    />
                  </label>
                  <label className="sb-attach-schedule-check sb-attach-schedule-field-wide">
                    <input
                      type="checkbox"
                      data-testid={`superbot-attachment-schedule-enabled-${scheduleId}`}
                      checked={record.enabled}
                      disabled={busy}
                      onChange={(event) =>
                        controller.setEnabled(scheduleId, event.target.checked)
                      }
                    />
                    <span className="sb-attach-schedule-check-copy">
                      <span className="sb-attach-schedule-check-title">
                        {t('superbot.attachment.schedule.enabledField')}
                      </span>
                      <span
                        className="sb-attach-schedule-hint"
                        data-testid={`superbot-attachment-schedule-enabled-state-${scheduleId}`}
                      >
                        {record.enabled
                          ? t('schedules.state.enabled')
                          : t('schedules.state.paused')}
                      </span>
                    </span>
                  </label>
                </div>
                {ready.error ? (
                  <p
                    className="sb-attach-schedule-error"
                    role="alert"
                    data-testid={`superbot-attachment-schedule-error-${scheduleId}`}
                  >
                    {ready.error}
                  </p>
                ) : null}
                {ready.notice ? (
                  <p
                    className="sb-attach-schedule-status"
                    role="status"
                    data-testid={`superbot-attachment-schedule-status-${scheduleId}`}
                  >
                    {ready.notice}
                  </p>
                ) : null}
                <div className="sb-attach-schedule-actions">
                  <button
                    type="button"
                    className="sb-btn sb-btn-sm"
                    data-testid={`superbot-attachment-schedule-cancel-${scheduleId}`}
                    disabled={busy}
                    onClick={() => controller.cancel(scheduleId)}
                  >
                    {t('schedules.form.cancel')}
                  </button>
                  <button
                    type="button"
                    className="sb-btn sb-btn-sm sb-btn-primary"
                    data-testid={`superbot-attachment-schedule-save-${scheduleId}`}
                    disabled={busy}
                    onClick={() => controller.save(scheduleId)}
                  >
                    {t('schedules.form.save')}
                  </button>
                </div>
              </div>
            </>
          ) : null}
        </section>
      ) : null}
    </article>
  )
}
