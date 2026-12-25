import { useEffect, useMemo, useRef, useState } from 'react'
import { useI18n } from '../../i18n/LanguageProvider'
import type { MessageKey } from '../../i18n/catalogue'
import Icon from '../../shell/Icon'
import {
  loadChannelPeers,
  loadChannels,
  type ChannelPeer,
  type ChannelRecord,
} from '../channels/client'
import {
  localTimeZone,
  saveSchedule,
  utcOffsetMinutes,
  type ScheduleRecord,
} from './client'
import { formatNextRun, nextRunAfter, parseCron } from './cron'

const CRON_PATTERN = /^\s*\S+(\s+\S+){4}\s*$/

const PERMISSIONS = ['medium', 'high', 'full', 'readonly'] as const
const PERMISSION_KEYS: Record<(typeof PERMISSIONS)[number], MessageKey> = {
  medium: 'schedules.form.permission.medium',
  high: 'schedules.form.permission.high',
  full: 'schedules.form.permission.full',
  readonly: 'schedules.form.permission.readonly',
}
const OUTPUTS = ['library', 'inline', 'mail', 'im'] as const
const OUTPUT_KEYS: Record<(typeof OUTPUTS)[number], MessageKey> = {
  library: 'schedules.form.output.library',
  inline: 'schedules.form.output.inline',
  mail: 'schedules.form.output.mail',
  im: 'schedules.form.output.im',
}

export interface ScheduleAgentChoice {
  id: string
  name: string
  model: string
}

export default function NewScheduleDialog({
  open,
  sample = false,
  agents = [],
  initial = null,
  onClose,
  onNotice,
  onSaved,
}: {
  open: boolean
  /** Sample mode keeps the prototype's notices and never touches the host. */
  sample?: boolean
  agents?: ScheduleAgentChoice[]
  /** A row being edited; `null` creates a new schedule. */
  initial?: ScheduleRecord | null
  onClose: () => void
  onNotice: (message: string) => void
  onSaved?: () => Promise<void> | void
}) {
  const { language, t } = useI18n()
  const ref = useRef<HTMLDivElement>(null)
  const [name, setName] = useState('')
  const [agentId, setAgentId] = useState('')
  const [cron, setCron] = useState('0 9 * * 1-5')
  const [timezone, setTimezone] = useState('')
  const [prompt, setPrompt] = useState('')
  const [permission, setPermission] = useState<(typeof PERMISSIONS)[number]>('medium')
  const [output, setOutput] = useState<(typeof OUTPUTS)[number]>('library')
  const [channels, setChannels] = useState<ChannelRecord[]>([])
  const [allChannels, setAllChannels] = useState<ChannelRecord[]>([])
  const [channelId, setChannelId] = useState('')
  const [peers, setPeers] = useState<ChannelPeer[]>([])
  const [channelPeerKey, setChannelPeerKey] = useState('')
  const [notifyChannelId, setNotifyChannelId] = useState('')
  const [notifyPeers, setNotifyPeers] = useState<ChannelPeer[]>([])
  const [notifyChannelPeerKey, setNotifyChannelPeerKey] = useState('')
  const [notify, setNotify] = useState(true)
  const [error, setError] = useState('')
  const [saving, setSaving] = useState(false)

  useEffect(() => {
    if (!open) return
    setName(initial?.name ?? '')
    setAgentId(initial?.agentId ?? agents[0]?.id ?? '')
    setCron(initial?.cron ?? '0 9 * * 1-5')
    setTimezone(initial?.timeZone ?? localTimeZone())
    setPrompt(initial?.prompt ?? '')
    setPermission(
      (PERMISSIONS as readonly string[]).includes(initial?.permission ?? '')
        ? (initial?.permission as (typeof PERMISSIONS)[number])
        : 'medium',
    )
    setOutput(
      (OUTPUTS as readonly string[]).includes(initial?.outputTarget ?? '')
        ? (initial?.outputTarget as (typeof OUTPUTS)[number])
        : 'library',
    )
    setChannels([])
    setAllChannels([])
    setChannelId(initial?.outputTarget?.toLowerCase() === 'im' ? initial?.channelId ?? '' : '')
    setPeers([])
    setChannelPeerKey(initial?.outputTarget?.toLowerCase() === 'im' ? initial?.channelPeerKey ?? '' : '')
    setNotifyChannelId(initial?.notifyChannelId ?? '')
    setNotifyPeers([])
    setNotifyChannelPeerKey(initial?.notifyChannelPeerKey ?? '')
    setNotify(true)
    setError('')
    setSaving(false)
  }, [agents, initial, open])

  useEffect(() => {
    if (!open) return
    const root = ref.current
    if (!root) return
    const focusables = () =>
      Array.from(
        root.querySelectorAll<HTMLElement>(
          'button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])',
        ),
      )
    window.setTimeout(() => focusables()[0]?.focus(), 0)
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.preventDefault()
        onClose()
        return
      }
      if (event.key !== 'Tab') return
      const items = focusables()
      if (items.length === 0) {
        event.preventDefault()
        return
      }
      const first = items[0]
      const last = items[items.length - 1]
      if (event.shiftKey && document.activeElement === first) {
        event.preventDefault()
        last.focus()
      } else if (!event.shiftKey && document.activeElement === last) {
        event.preventDefault()
        first.focus()
      }
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [open, onClose])

  useEffect(() => {
    if (!open || sample) {
      setChannels([])
      setAllChannels([])
      return
    }
    let cancelled = false
    void loadChannels()
      .then((overview) => {
        if (cancelled) return
        const all = Array.isArray(overview?.channels) ? overview.channels : []
        setAllChannels(all)
        // Only channels that are enabled and actually connected can be picked.
        setChannels(all.filter((channel) => channel.enabled === true && channel.status === 'running'))
      })
      .catch(() => {
        if (cancelled) return
        setAllChannels([])
        setChannels([])
      })
    return () => {
      cancelled = true
    }
  }, [open, sample])

  useEffect(() => {
    if (!open || sample || output !== 'im' || !channelId) {
      setPeers([])
      return
    }
    let cancelled = false
    void loadChannelPeers(channelId)
      .then((rows) => {
        if (cancelled) return
        const list = Array.isArray(rows) ? rows : []
        setPeers(list)
      })
      .catch(() => {
        if (cancelled) return
        setPeers([])
      })
    return () => {
      cancelled = true
    }
  }, [channelId, open, output, sample])

  useEffect(() => {
    if (!open || sample || !notifyChannelId) {
      setNotifyPeers([])
      return
    }
    let cancelled = false
    void loadChannelPeers(notifyChannelId)
      .then((rows) => {
        if (cancelled) return
        const list = Array.isArray(rows) ? rows : []
        setNotifyPeers(list)
      })
      .catch(() => {
        if (cancelled) return
        setNotifyPeers([])
      })
    return () => {
      cancelled = true
    }
  }, [notifyChannelId, open, sample])

  const channelLabel = (id: string) =>
    allChannels.find((channel) => channel.id === id)?.name || id

  const peerLabel = (peer: ChannelPeer) =>
    `${peer.peerName || peer.peerKey}${peer.sessionId ? '' : t('schedules.form.peerAllowlistSuffix')}`

  const paused = Boolean(initial && !initial.enabled)
  const cronStatus = useMemo(() => {
    const parsed = parseCron(cron)
    if (!parsed) return { kind: 'invalid' as const }
    if (paused) return { kind: 'paused' as const }
    const next = nextRunAfter(parsed, new Date(), utcOffsetMinutes())
    return next ? { kind: 'next' as const, next } : { kind: 'none' as const }
  }, [cron, open, paused, timezone])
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

  if (!open) return null

  const submit = async () => {
    if (!name.trim()) {
      setError(t('schedules.validation.nameRequired'))
      return
    }
    if (!CRON_PATTERN.test(cron)) {
      setError(t('schedules.validation.cronInvalid'))
      return
    }
    if (!sample && !agentId) {
      setError(t('schedules.validation.agentRequired'))
      return
    }
    if (!sample && output === 'im') {
      if (!channelId) {
        setError(t('schedules.validation.channelRequired'))
        return
      }
      if (!channelPeerKey) {
        setError(t('schedules.validation.peerRequired'))
        return
      }
    }
    if (!sample && notifyChannelId && !notifyChannelPeerKey) {
      setError(t('schedules.validation.notifyPeerRequired'))
      return
    }
    if (sample) {
      setError('')
      onClose()
      onNotice(t('schedules.notice.create'))
      return
    }
    setSaving(true)
    try {
      const saved = await saveSchedule({
        id: initial?.id,
        name: name.trim(),
        cron: cron.trim(),
        timeZone: timezone,
        utcOffsetMinutes: utcOffsetMinutes(),
        agentId,
        prompt: prompt.trim() || name.trim(),
        permission,
        outputTarget: output,
        channelId: output === 'im' ? channelId : '',
        channelPeerKey: output === 'im' ? channelPeerKey : '',
        notifyChannelId: notifyChannelId || '',
        notifyChannelPeerKey: notifyChannelPeerKey || '',
        enabled: initial ? initial.enabled : true,
      })
      setError('')
      onClose()
      await onSaved?.()
      onNotice(
        initial
          ? t('schedules.notice.saved', { name: saved.name })
          : t('schedules.notice.created', { name: saved.name }),
      )
    } catch (cause) {
      setSaving(false)
      setError(cause instanceof Error ? cause.message : String(cause))
    }
  }

  return (
    <div
      className="sc-backdrop"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) onClose()
      }}
    >
      <div ref={ref} className="sc-dialog" role="dialog" aria-modal="true" aria-labelledby="sc-dialog-title">
        <div className="sc-dialog-head">
          <div>
            <h2 id="sc-dialog-title">{initial ? t('schedules.dialog.editTitle') : t('schedules.dialog.title')}</h2>
            <p>{t('schedules.dialog.description')}</p>
          </div>
          <button type="button" className="sc-iconbtn" aria-label={t('schedules.form.close')} onClick={onClose}>
            <Icon name="x" size={15} />
          </button>
        </div>
        <div className="sc-dialog-body">
          <div className="sc-form-grid">
            <label className="sc-field">
              <span>{t('schedules.form.name')}</span>
              <input value={name} placeholder={t('schedules.form.namePlaceholder')} onChange={(event) => { setName(event.target.value); setError('') }} />
            </label>
            <label className="sc-field">
              <span>{t('schedules.form.agent')}</span>
              <select value={agentId} onChange={(event) => { setAgentId(event.target.value); setError('') }}>
                {agents.length === 0 ? <option value="">{t('schedules.form.noAgent')}</option> : null}
                {agents.map((choice) => (
                  <option key={choice.id} value={choice.id}>{choice.name}</option>
                ))}
              </select>
            </label>
            <div className="sc-field-cell">
              <label className="sc-field">
                <span>{t('schedules.form.cron')}</span>
                <input className="mono" value={cron} onChange={(event) => { setCron(event.target.value); setError('') }} />
              </label>
              <small className="sc-field-hint" data-testid="schedule-cron-hint">{cronHint}</small>
            </div>
            <label className="sc-field">
              <span>{t('schedules.form.timezone')}</span>
              <input className="mono" value={timezone} onChange={(event) => setTimezone(event.target.value)} />
            </label>
          </div>
          <div className="sc-field-cell">
            <label className="sc-field">
              <span>{t('schedules.form.prompt')}</span>
              <textarea rows={3} value={prompt} placeholder={t('schedules.form.promptPlaceholder')} onChange={(event) => setPrompt(event.target.value)} />
            </label>
            <small className="sc-field-hint">{t('schedules.form.promptHint')}</small>
          </div>
          <div className="sc-form-grid">
            <label className="sc-field">
              <span>{t('schedules.form.permission')}</span>
              <select value={permission} onChange={(event) => setPermission(event.target.value as (typeof PERMISSIONS)[number])}>
                {PERMISSIONS.map((key) => <option key={key} value={key}>{t(PERMISSION_KEYS[key])}</option>)}
              </select>
            </label>
            <label className="sc-field">
              <span>{t('schedules.form.output')}</span>
              <select value={output} onChange={(event) => setOutput(event.target.value as (typeof OUTPUTS)[number])}>
                {OUTPUTS.map((key) => <option key={key} value={key}>{t(OUTPUT_KEYS[key])}</option>)}
              </select>
            </label>
          </div>
          {output === 'im' ? (
            <div className="sc-form-grid">
              <label className="sc-field">
                <span>{t('schedules.form.channel')}</span>
                <select
                  value={channelId}
                  onChange={(event) => {
                    setChannelId(event.target.value)
                    setChannelPeerKey('')
                    setError('')
                  }}
                >
                  <option value="">
                    {channels.length > 0 || channelId
                      ? t('schedules.form.channelPlaceholder')
                      : t('schedules.form.noChannels')}
                  </option>
                  {channelId && !channels.some((channel) => channel.id === channelId) ? (
                    <option value={channelId}>{channelLabel(channelId)}</option>
                  ) : null}
                  {channels.map((channel) => (
                    <option key={channel.id} value={channel.id}>{channel.name}</option>
                  ))}
                </select>
              </label>
              <label className="sc-field">
                <span>{t('schedules.form.recipient')}</span>
                <select
                  value={channelPeerKey}
                  disabled={!channelId}
                  onChange={(event) => {
                    setChannelPeerKey(event.target.value)
                    setError('')
                  }}
                >
                  <option value="">
                    {peers.length > 0
                      ? t('schedules.form.recipientPlaceholder')
                      : t('schedules.form.noPeers')}
                  </option>
                  {channelPeerKey && !peers.some((peer) => peer.peerKey === channelPeerKey) ? (
                    <option value={channelPeerKey}>{channelPeerKey}</option>
                  ) : null}
                  {peers.map((peer) => (
                    <option key={peer.peerKey} value={peer.peerKey}>
                      {peerLabel(peer)}
                    </option>
                  ))}
                </select>
              </label>
            </div>
          ) : null}
          <div className="sc-form-grid">
            <label className="sc-field">
              <span>{t('schedules.form.notifyChannel')}</span>
              <select
                value={notifyChannelId}
                onChange={(event) => {
                  setNotifyChannelId(event.target.value)
                  setNotifyChannelPeerKey('')
                  setError('')
                }}
              >
                <option value="">{t('schedules.form.notifyNone')}</option>
                {notifyChannelId && !channels.some((channel) => channel.id === notifyChannelId) ? (
                  <option value={notifyChannelId}>{channelLabel(notifyChannelId)}</option>
                ) : null}
                {channels.map((channel) => (
                  <option key={channel.id} value={channel.id}>{channel.name}</option>
                ))}
              </select>
            </label>
            <label className="sc-field">
              <span>{t('schedules.form.notifyRecipient')}</span>
              <select
                value={notifyChannelPeerKey}
                disabled={!notifyChannelId}
                onChange={(event) => {
                  setNotifyChannelPeerKey(event.target.value)
                  setError('')
                }}
              >
                <option value="">
                  {notifyPeers.length > 0
                    ? t('schedules.form.recipientPlaceholder')
                    : t('schedules.form.noPeers')}
                </option>
                {notifyChannelPeerKey && !notifyPeers.some((peer) => peer.peerKey === notifyChannelPeerKey) ? (
                  <option value={notifyChannelPeerKey}>{notifyChannelPeerKey}</option>
                ) : null}
                {notifyPeers.map((peer) => (
                  <option key={peer.peerKey} value={peer.peerKey}>
                    {peerLabel(peer)}
                  </option>
                ))}
              </select>
            </label>
            {(output === 'im' && channelId) || notifyChannelId ? (
              <small className="sc-field-hint sc-field-full" data-testid="schedule-allowlist-hint">
                {t('schedules.form.recipientAllowlistHint')}
              </small>
            ) : null}
            {channels.length === 0 && !notifyChannelId && !(output === 'im' && channelId) ? (
              <small className="sc-field-hint sc-field-full" data-testid="schedule-no-connected-channels">
                {t('schedules.form.noChannels')}
              </small>
            ) : null}
          </div>
          <label className="sc-check">
            <input type="checkbox" checked={notify} onChange={(event) => setNotify(event.target.checked)} />
            <span>
              <span className="sc-check-title">{t('schedules.form.notify')}</span>
              <span className="sc-check-sub">{t('schedules.form.notifySub')}</span>
            </span>
          </label>
          {error ? <p className="sc-error" role="alert">{error}</p> : null}
        </div>
        <div className="sc-dialog-foot">
          <span className="sc-muted sc-spread">{t('schedules.form.footnote')}</span>
          <button type="button" className="sc-btn" onClick={onClose}>{t('schedules.form.cancel')}</button>
          <button type="button" className="sc-btn sc-btn-primary" disabled={saving} onClick={() => void submit()}>
            {initial ? t('schedules.form.save') : t('schedules.form.create')}
          </button>
        </div>
      </div>
    </div>
  )
}
