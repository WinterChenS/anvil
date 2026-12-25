import { useCallback, useEffect, useState } from 'react'
import { useI18n } from '../../i18n/LanguageProvider'
import type { MessageKey } from '../../i18n/catalogue'
import Icon from '../../shell/Icon'
import { listenHost } from '../../host/tauri'
import {
  CHANNELS_EVENT,
  deleteChannel,
  hasChannelHost,
  loadChannelPeers,
  loadChannels,
  pushChannel,
  renameChannelPeer,
  restartChannel,
  saveChannel,
  toggleChannel,
  type ChannelAgent,
  type ChannelDraft,
  type ChannelField,
  type ChannelOverview,
  type ChannelPeer,
  type ChannelRecord,
  type ChannelStatus,
  type ChannelType,
} from './client'
import './channels.css'

const STATUS_KEYS: Record<ChannelStatus, MessageKey> = {
  stopped: 'channels.status.stopped',
  starting: 'channels.status.starting',
  running: 'channels.status.running',
  reconnecting: 'channels.status.reconnecting',
  error: 'channels.status.error',
}

const FIELD_LABEL_KEYS: Record<string, MessageKey> = {
  appKey: 'channels.fields.appKey.label',
  appSecret: 'channels.fields.appSecret.label',
  robotCode: 'channels.fields.robotCode.label',
  allowedStaffIds: 'channels.fields.allowedStaffIds.label',
  allowedGroupIds: 'channels.fields.allowedGroupIds.label',
  permission: 'channels.fields.permission.label',
}

const FIELD_HINT_KEYS: Record<string, MessageKey> = {
  appKey: 'channels.fields.appKey.hint',
  appSecret: 'channels.fields.appSecret.hint',
  robotCode: 'channels.fields.robotCode.hint',
  allowedStaffIds: 'channels.fields.allowedStaffIds.hint',
  allowedGroupIds: 'channels.fields.allowedGroupIds.hint',
  permission: 'channels.fields.permission.hint',
}

const CHANNEL_KIND_KEYS: Record<string, MessageKey> = {
  DINGTALK_BOT: 'channels.type.dingtalkBot',
}

function channelKindLabel(kind: string, fallback: string, t: (key: MessageKey) => string): string {
  const key = CHANNEL_KIND_KEYS[kind.trim().toUpperCase()]
  return key ? t(key) : fallback || kind
}

function statusKey(status: string): MessageKey {
  return STATUS_KEYS[status as ChannelStatus] ?? 'channels.status.stopped'
}

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error)
}

function fieldLabel(field: ChannelField, t: (key: MessageKey) => string): string {
  const key = FIELD_LABEL_KEYS[field.key]
  return key ? t(key) : field.label
}

function fieldHint(field: ChannelField, t: (key: MessageKey) => string): string {
  const key = FIELD_HINT_KEYS[field.key]
  return key ? t(key) : field.hint
}

/**
 * The IM channels page: the in-app entry to DingTalk bot channels.
 *
 * Every action goes through the Tauri host commands and uses the masked
 * overview they return; no channel secret ever reaches this page.
 */
export default function ChannelsPage() {
  const { t } = useI18n()
  const host = hasChannelHost()
  const [view, setView] = useState<ChannelOverview | null>(null)
  const [loading, setLoading] = useState(host)
  const [failure, setFailure] = useState('')
  const [notice, setNotice] = useState('')
  const [form, setForm] = useState<{ channel: ChannelRecord | null } | null>(null)
  const [peersFor, setPeersFor] = useState<ChannelRecord | null>(null)
  const [confirmDelete, setConfirmDelete] = useState<string | null>(null)
  const [busy, setBusy] = useState('')

  const reload = useCallback(async () => {
    if (!host) return
    setLoading(true)
    try {
      const next = await loadChannels()
      setView(next)
      setFailure('')
    } catch (error) {
      setFailure(errorMessage(error))
    } finally {
      setLoading(false)
    }
  }, [host])

  useEffect(() => {
    void reload()
  }, [reload])

  useEffect(() => {
    if (!host) return
    let disposed = false
    let unsubscribe: (() => void) | null = null
    void listenHost(CHANNELS_EVENT, () => {
      void reload()
    })
      .then((fn) => {
        if (disposed) fn()
        else unsubscribe = fn
      })
      .catch(() => {
        // A host without the event plugin still renders the page; the initial
        // load and manual actions work through commands alone.
      })
    return () => {
      disposed = true
      unsubscribe?.()
    }
  }, [host, reload])

  const runAction = async (
    channelId: string,
    action: () => Promise<ChannelOverview>,
    success: string,
  ) => {
    setBusy(channelId)
    try {
      const next = await action()
      setView(next)
      setFailure('')
      setNotice(success)
    } catch (error) {
      setNotice('')
      setFailure(errorMessage(error))
    } finally {
      setBusy('')
    }
  }

  const onSave = async (draft: ChannelDraft) => {
    const next = await saveChannel(draft)
    setView(next)
    setForm(null)
    setFailure('')
    setNotice(t('channels.notice.saved', { name: draft.name }))
  }

  const channels = view?.channels ?? []
  const enabledAgents = (view?.agents ?? []).filter((agent) => agent.enabled)
  const channelType = view?.types[0] ?? null

  return (
    <section className="ch-page" data-testid="channels-page" data-sample="false">
      <span className="ch-sr-only" id="route-marker" data-testid="page-marker">
        DINGTALK-IM channels · /channels
      </span>
      <div className="ch-page-head">
        <div>
          <h1>{t('channels.title')}</h1>
          <p>{t('channels.description')}</p>
        </div>
        <div className="ch-head-actions">
          <button
            type="button"
            className="ch-btn ch-btn-primary"
            data-testid="channels-add"
            disabled={!host || !channelType}
            title={host ? t('channels.add') : t('channels.hostUnavailable')}
            onClick={(event) => {
              event.currentTarget.blur()
              setForm({ channel: null })
            }}
          >
            <Icon name="plus" size={14} />
            {t('channels.add')}
          </button>
        </div>
      </div>

      {!host ? (
        <div className="ch-banner" data-testid="channel-host-unavailable" role="status">
          {t('channels.hostUnavailable')}
        </div>
      ) : null}
      {failure ? (
        <div className="ch-banner is-danger" data-testid="channel-error" role="alert">
          {failure}
        </div>
      ) : null}
      {notice ? (
        <div className="ch-banner is-notice" data-testid="channel-notice" role="status">
          {notice}
        </div>
      ) : null}
      {loading ? (
        <div className="ch-loading" data-testid="channel-loading" role="status">
          {t('channels.loading')}
        </div>
      ) : null}

      {channels.length > 0 ? (
        <div className="ch-grid" data-testid="channel-grid">
          {channels.map((channel) => (
            <article
              key={channel.id}
              className="ch-card"
              data-testid="channel-card"
              data-channel={channel.id}
              data-status={channel.status}
            >
              <div className="ch-card-head">
                <span className="ch-logo">
                  <Icon name="link" size={16} />
                </span>
                <div className="ch-card-title">
                  <div className="ch-card-name-row">
                    <h3 title={channel.name}>{channel.name}</h3>
                    <span className={`ch-status is-${channel.status}`}>
                      <i aria-hidden="true" />
                      {t(statusKey(channel.status))}
                    </span>
                  </div>
                  <div className="ch-card-kind">{channelKindLabel(channel.kind, channel.kindName, t)}</div>
                </div>
              </div>

              <dl className="ch-facts">
                <div>
                  <dt>{t('channels.agent')}</dt>
                  <dd>{channel.agentName || channel.agentId || '—'}</dd>
                </div>
                <div>
                  <dt>{t('channels.peerCountLabel')}</dt>
                  <dd>{t('channels.peerCount', { count: channel.peerCount })}</dd>
                </div>
                <div>
                  <dt>{t('channels.lastConnected')}</dt>
                  <dd>
                    {channel.lastConnectedAt
                      ? (
                          <time className="mono" dateTime={channel.lastConnectedAt}>
                            {t('channels.connectedAt', { time: channel.lastConnectedAt })}
                          </time>
                        )
                      : t('channels.neverConnected')}
                  </dd>
                </div>
              </dl>

              {channel.lastError ? (
                <div
                  className="ch-card-error"
                  data-testid={`channel-last-error-${channel.id}`}
                  title={channel.lastError}
                >
                  {channel.lastError}
                </div>
              ) : null}

              <div className="ch-card-actions">
                <button
                  type="button"
                  className="ch-btn ch-btn-sm"
                  data-testid={`channel-toggle-${channel.id}`}
                  disabled={busy === channel.id}
                  onClick={() =>
                    void runAction(
                      channel.id,
                      () => toggleChannel(channel.id, !channel.enabled),
                      t('channels.notice.toggled', { name: channel.name }),
                    )
                  }
                >
                  {channel.enabled ? t('channels.action.disable') : t('channels.action.enable')}
                </button>
                <button
                  type="button"
                  className="ch-btn ch-btn-sm"
                  data-testid={`channel-restart-${channel.id}`}
                  disabled={busy === channel.id}
                  onClick={() =>
                    void runAction(
                      channel.id,
                      () => restartChannel(channel.id),
                      t('channels.notice.restarted', { name: channel.name }),
                    )
                  }
                >
                  {t('channels.action.restart')}
                </button>
                <button
                  type="button"
                  className="ch-btn ch-btn-sm"
                  data-testid={`channel-edit-${channel.id}`}
                  onClick={() => setForm({ channel })}
                >
                  {t('channels.action.edit')}
                </button>
                <button
                  type="button"
                  className="ch-btn ch-btn-sm"
                  data-testid={`channel-peers-${channel.id}`}
                  onClick={() => setPeersFor(channel)}
                >
                  {t('channels.action.peers')} · {channel.peerCount}
                </button>
                <button
                  type="button"
                  className={`ch-btn ch-btn-sm ch-btn-danger${confirmDelete === channel.id ? ' is-confirming' : ''}`}
                  data-testid={`channel-delete-${channel.id}`}
                  disabled={busy === channel.id}
                  onClick={() => {
                    if (confirmDelete !== channel.id) {
                      setConfirmDelete(channel.id)
                      return
                    }
                    setConfirmDelete(null)
                    void runAction(
                      channel.id,
                      () => deleteChannel(channel.id),
                      t('channels.notice.deleted', { name: channel.name }),
                    )
                  }}
                >
                  {confirmDelete === channel.id
                    ? t('channels.form.deleteConfirm')
                    : t('channels.action.delete')}
                </button>
              </div>
            </article>
          ))}
        </div>
      ) : !loading ? (
        <div className="ch-empty" data-testid="channel-empty">
          <span className="ch-logo">
            <Icon name="link" size={18} />
          </span>
          <h2>{t('channels.empty')}</h2>
          <p>{t('channels.emptyBody')}</p>
        </div>
      ) : null}

      {form && channelType ? (
        <ChannelFormDialog
          key={form.channel?.id ?? 'new'}
          channel={form.channel}
          type={channelType}
          agents={enabledAgents}
          onClose={() => setForm(null)}
          onSave={onSave}
        />
      ) : null}

      {peersFor ? (
        <ChannelPeersDialog
          channel={peersFor}
          onClose={() => setPeersFor(null)}
          onNotice={(message) => {
            setNotice(message)
            setFailure('')
          }}
          onRenamed={() => void reload()}
        />
      ) : null}
    </section>
  )
}

function ChannelFormDialog({
  channel,
  type,
  agents,
  onClose,
  onSave,
}: {
  channel: ChannelRecord | null
  type: ChannelType
  agents: ChannelAgent[]
  onClose: () => void
  onSave: (draft: ChannelDraft) => Promise<void>
}) {
  const { t } = useI18n()
  const title = channel ? t('channels.form.editTitle') : t('channels.form.addTitle')
  const [name, setName] = useState(channel?.name ?? '')
  const [agentId, setAgentId] = useState(channel?.agentId ?? agents[0]?.id ?? '')
  const [enabled, setEnabled] = useState(channel ? channel.enabled : true)
  const [values, setValues] = useState<Record<string, string>>(() => {
    const initial: Record<string, string> = {}
    for (const field of type.fields) {
      if (field.secret) {
        initial[field.key] = ''
      } else if (channel && channel.config[field.key] !== undefined) {
        initial[field.key] = channel.config[field.key]
      } else if (field.kind === 'select') {
        initial[field.key] = field.options[0]?.value ?? ''
      } else {
        initial[field.key] = ''
      }
    }
    return initial
  })
  const [error, setError] = useState('')
  const [saving, setSaving] = useState(false)

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.preventDefault()
        onClose()
      }
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [onClose])

  const permission = values.permission ?? ''
  const fullAccess = permission === 'full'

  const submit = async () => {
    setError('')
    if (!name.trim()) {
      setError(t('channels.form.required', { field: t('channels.form.name') }))
      return
    }
    if (!agentId.trim()) {
      setError(t('channels.form.required', { field: t('channels.form.agent') }))
      return
    }
    const config: Record<string, string> = {}
    for (const field of type.fields) {
      const value = (values[field.key] ?? '').trim()
      const stored = Boolean(channel?.secretsSet.includes(field.key) && field.secret)
      const listEmpty =
        (field.key === 'allowedStaffIds' || field.key === 'allowedGroupIds') &&
        value.split(/[,\n]/).map((item) => item.trim()).filter(Boolean).length === 0
      if (field.required && (listEmpty || (!value && !stored))) {
        setError(t('channels.form.required', { field: fieldLabel(field, t) }))
        return
      }
      config[field.key] =
        field.kind === 'select' && !value ? field.options[0]?.value ?? '' : value
    }
    setSaving(true)
    try {
      await onSave({
        id: channel?.id,
        kind: type.id,
        name: name.trim(),
        agentId,
        enabled,
        config,
      })
    } catch (cause) {
      setError(errorMessage(cause))
    } finally {
      setSaving(false)
    }
  }

  return (
    <div
      className="ch-backdrop"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) onClose()
      }}
    >
      <div
        className="ch-dialog ch-dialog-wide"
        role="dialog"
        aria-modal="true"
        aria-label={title}
        data-testid="channel-form-dialog"
      >
        <div className="ch-dialog-head">
          <div>
            <h2>{title}</h2>
            <p className="mono">{channelKindLabel(type.id, type.name, t)}</p>
          </div>
          <button
            type="button"
            className="ch-iconbtn"
            aria-label={t('channels.form.closeDialog')}
            onClick={onClose}
          >
            <Icon name="x" size={15} />
          </button>
        </div>

        <div className="ch-dialog-body">
          <label className="ch-field">
            <span>{t('channels.form.name')}</span>
            <input
              data-testid="channel-form-name"
              value={name}
              placeholder={t('channels.form.namePlaceholder')}
              onChange={(event) => {
                setName(event.target.value)
                setError('')
              }}
            />
          </label>

          <label className="ch-field">
            <span>{t('channels.form.agent')}</span>
            <select
              data-testid="channel-form-agent"
              value={agentId}
              onChange={(event) => {
                setAgentId(event.target.value)
                setError('')
              }}
            >
              {agents.length === 0 ? <option value="">{t('channels.form.noAgent')}</option> : null}
              {agents.map((agent) => (
                <option key={agent.id} value={agent.id}>{agent.name}</option>
              ))}
            </select>
          </label>

          {type.fields.map((field) => {
            const stored = Boolean(channel?.secretsSet.includes(field.key) && field.secret)
            const label = fieldLabel(field, t)
            const hint = fieldHint(field, t)
            const value = values[field.key] ?? ''
            if (field.key === 'permission') {
              return (
                <label key={field.key} className="ch-field">
                  <span>{label}</span>
                  <select
                    data-testid={`channel-field-${field.key}`}
                    className={`ch-select${fullAccess ? ' is-danger' : ''}`}
                    value={value}
                    onChange={(event) => {
                      setValues((current) => ({ ...current, [field.key]: event.target.value }))
                      setError('')
                    }}
                  >
                    {field.options.map((option) => (
                      <option key={option.value} value={option.value}>
                        {option.value === 'inherit'
                          ? t('channels.permission.inherit')
                          : option.value === 'readonly'
                            ? t('channels.permission.readonly')
                            : option.value === 'full'
                              ? t('channels.permission.full')
                              : option.label}
                      </option>
                    ))}
                  </select>
                  {fullAccess ? (
                    <p
                      className="ch-permission-warning"
                      data-testid="channel-permission-warning"
                      role="note"
                    >
                      {t('channels.permission.hint')}
                    </p>
                  ) : null}
                  {hint ? <small className="ch-field-hint">{hint}</small> : null}
                </label>
              )
            }
            return (
              <label key={field.key} className="ch-field">
                <span>
                  {label}
                  {field.required ? <i className="ch-required" aria-hidden="true">*</i> : null}
                  {stored ? <span className="ch-chip">{t('channels.form.stored')}</span> : null}
                </span>
                {field.kind === 'select' ? (
                  <select
                    data-testid={`channel-field-${field.key}`}
                    value={value}
                    onChange={(event) => {
                      setValues((current) => ({ ...current, [field.key]: event.target.value }))
                      setError('')
                    }}
                  >
                    {field.options.map((option) => (
                      <option key={option.value} value={option.value}>{option.label}</option>
                    ))}
                  </select>
                ) : (
                  <input
                    type={field.kind === 'password' ? 'password' : 'text'}
                    autoComplete={field.kind === 'password' ? 'new-password' : 'off'}
                    data-testid={`channel-field-${field.key}`}
                    value={value}
                    placeholder={stored ? t('channels.form.secretStored') : field.placeholder}
                    onChange={(event) => {
                      setValues((current) => ({ ...current, [field.key]: event.target.value }))
                      setError('')
                    }}
                  />
                )}
                {hint ? <small className="ch-field-hint">{hint}</small> : null}
              </label>
            )
          })}

          <label className="ch-check">
            <input
              type="checkbox"
              data-testid="channel-form-enabled"
              checked={enabled}
              onChange={(event) => setEnabled(event.target.checked)}
            />
            <span>{t('channels.form.enabled')}</span>
          </label>

          {error ? <p className="ch-error" role="alert">{error}</p> : null}
        </div>

        <div className="ch-dialog-foot">
          <button
            type="button"
            className="ch-btn ch-btn-ghost"
            data-testid="channel-form-cancel"
            onClick={onClose}
          >
            {t('channels.form.cancel')}
          </button>
          <button
            type="button"
            className="ch-btn ch-btn-primary"
            data-testid="channel-form-submit"
            disabled={saving}
            onClick={() => void submit()}
          >
            {saving ? t('channels.form.saving') : t('channels.form.save')}
          </button>
        </div>
      </div>
    </div>
  )
}

function ChannelPeersDialog({
  channel,
  onClose,
  onNotice,
  onRenamed,
}: {
  channel: ChannelRecord
  onClose: () => void
  onNotice: (message: string) => void
  onRenamed: () => void
}) {
  const { t } = useI18n()
  const [peers, setPeers] = useState<ChannelPeer[] | null>(null)
  const [error, setError] = useState('')
  const [editing, setEditing] = useState<string | null>(null)
  const [name, setName] = useState('')
  const [saving, setSaving] = useState(false)
  const [pushTexts, setPushTexts] = useState<Record<string, string>>({})
  const [pushing, setPushing] = useState<string | null>(null)

  useEffect(() => {
    let active = true
    setPeers(null)
    setError('')
    loadChannelPeers(channel.id)
      .then((rows) => {
        if (active) setPeers(rows)
      })
      .catch((cause) => {
        if (active) setError(errorMessage(cause))
      })
    return () => {
      active = false
    }
  }, [channel.id])

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.preventDefault()
        onClose()
      }
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [onClose])

  const pushTest = async (peer: ChannelPeer) => {
    if (!channel.enabled) return
    const text = (pushTexts[peer.peerKey] ?? '').trim()
    if (!text) {
      setError(t('channels.push.empty'))
      return
    }
    setPushing(peer.peerKey)
    setError('')
    try {
      const sent = await pushChannel(channel.id, peer.peerKey, text)
      setPushTexts((current) => ({ ...current, [peer.peerKey]: '' }))
      onNotice(t('channels.push.sent', { count: sent }))
    } catch (cause) {
      setError(errorMessage(cause))
    } finally {
      setPushing(null)
    }
  }

  const saveRename = async (peer: ChannelPeer) => {
    const trimmed = name.trim()
    if (!trimmed) {
      setError(t('channels.form.required', { field: t('channels.peers.name') }))
      return
    }
    setSaving(true)
    setError('')
    try {
      const rows = await renameChannelPeer(channel.id, peer.peerKey, trimmed)
      setPeers(rows)
      setEditing(null)
      onNotice(t('channels.notice.renamed'))
      onRenamed()
    } catch (cause) {
      setError(errorMessage(cause))
    } finally {
      setSaving(false)
    }
  }

  return (
    <div
      className="ch-backdrop"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) onClose()
      }}
    >
      <div
        className="ch-dialog ch-dialog-wide"
        role="dialog"
        aria-modal="true"
        aria-label={t('channels.peers.title')}
        data-testid="channel-peers-dialog"
      >
        <div className="ch-dialog-head">
          <div>
            <h2>{t('channels.peers.title')}</h2>
            <p>{channel.name}</p>
          </div>
          <button
            type="button"
            className="ch-iconbtn"
            aria-label={t('channels.form.closeDialog')}
            onClick={onClose}
          >
            <Icon name="x" size={15} />
          </button>
        </div>

        <div className="ch-dialog-body">
          {error ? <p className="ch-error" role="alert">{error}</p> : null}
          {peers === null && !error ? (
            <p className="ch-muted">{t('channels.peers.loading')}</p>
          ) : null}
          {peers && peers.length === 0 ? (
            <div className="ch-empty-compact" data-testid="channel-peers-empty">
              {t('channels.peers.empty')}
            </div>
          ) : null}
          {peers && peers.length > 0 && !channel.enabled ? (
            <p className="ch-field-hint" data-testid="channel-push-disabled">
              {t('channels.push.disabled')}
            </p>
          ) : null}
          {peers && peers.length > 0 ? (
            <div className="ch-peer-list">
              {peers.map((peer) => (
                <div
                  key={peer.peerKey}
                  className="ch-peer-row"
                  data-testid={`channel-peer-row-${peer.peerKey}`}
                >
                  <div className="ch-peer-head">
                    <span className={`ch-badge is-${peer.peerKind === 'group' ? 'group' : 'direct'}`}>
                      {t(peer.peerKind === 'group' ? 'channels.peers.group' : 'channels.peers.direct')}
                    </span>
                    {editing === peer.peerKey ? (
                      <input
                        className="ch-peer-input"
                        data-testid={`channel-peer-name-input-${peer.peerKey}`}
                        value={name}
                        aria-label={t('channels.peers.name')}
                        onChange={(event) => {
                          setName(event.target.value)
                          setError('')
                        }}
                      />
                    ) : (
                      <strong className="ch-peer-name">{peer.peerName}</strong>
                    )}
                  </div>
                  <dl className="ch-peer-facts">
                    <div>
                      <dt>{t('channels.peers.key')}</dt>
                      <dd className="mono">{peer.peerKey}</dd>
                    </div>
                    <div>
                      <dt>{t('channels.peers.session')}</dt>
                      <dd className="mono">{peer.sessionId}</dd>
                    </div>
                    <div>
                      <dt>{t('channels.peers.lastActive')}</dt>
                      <dd className="mono">{peer.lastActiveAt}</dd>
                    </div>
                  </dl>
                  <div className="ch-peer-actions">
                    <input
                      className="ch-peer-input"
                      data-testid={`channel-peer-push-input-${peer.peerKey}`}
                      value={pushTexts[peer.peerKey] ?? ''}
                      placeholder={t('channels.push.placeholder')}
                      aria-label={t('channels.push.label')}
                      disabled={!channel.enabled}
                      onChange={(event) => {
                        const value = event.target.value
                        setPushTexts((current) => ({ ...current, [peer.peerKey]: value }))
                        setError('')
                      }}
                    />
                    <button
                      type="button"
                      className="ch-btn ch-btn-sm ch-btn-primary"
                      data-testid={`channel-peer-push-${peer.peerKey}`}
                      disabled={
                        !channel.enabled ||
                        pushing === peer.peerKey ||
                        !(pushTexts[peer.peerKey] ?? '').trim()
                      }
                      onClick={() => void pushTest(peer)}
                    >
                      {pushing === peer.peerKey
                        ? t('channels.push.sending')
                        : t('channels.push.action')}
                    </button>
                  </div>
                  <div className="ch-peer-actions">
                    {editing === peer.peerKey ? (
                      <>
                        <button
                          type="button"
                          className="ch-btn ch-btn-sm ch-btn-primary"
                          data-testid={`channel-peer-save-${peer.peerKey}`}
                          disabled={saving}
                          onClick={() => void saveRename(peer)}
                        >
                          {t('channels.peers.save')}
                        </button>
                        <button
                          type="button"
                          className="ch-btn ch-btn-sm"
                          data-testid={`channel-peer-cancel-${peer.peerKey}`}
                          onClick={() => {
                            setEditing(null)
                            setError('')
                          }}
                        >
                          {t('channels.peers.cancel')}
                        </button>
                      </>
                    ) : (
                      <button
                        type="button"
                        className="ch-btn ch-btn-sm"
                        data-testid={`channel-peer-rename-${peer.peerKey}`}
                        onClick={() => {
                          setEditing(peer.peerKey)
                          setName(peer.peerName)
                          setError('')
                        }}
                      >
                        {t('channels.peers.rename')}
                      </button>
                    )}
                  </div>
                </div>
              ))}
            </div>
          ) : null}
        </div>

        <div className="ch-dialog-foot">
          <span className="ch-spacer" />
          <button type="button" className="ch-btn" onClick={onClose}>
            {t('channels.form.close')}
          </button>
        </div>
      </div>
    </div>
  )
}
