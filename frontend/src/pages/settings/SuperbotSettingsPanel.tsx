// 设置 → 超级 Bot.
//
// The switches that were once a page popover (enable, proactive follow-ups,
// content-driven proactive reply and idle minutes) live here. The panel reads
// the real host snapshot through the existing Superbot client, so every control
// reflects what the host reports and every write is an explicit `configure`
// command. Sample and plain-browser routes have no host snapshot and say so
// instead of inventing a state.

import { useCallback, useEffect, useRef, useState, type FormEvent, type ReactNode } from 'react'
import { useI18n } from '../../i18n/LanguageProvider'
import Icon from '../../shell/Icon'
import {
  describeSuperbotError,
  hasSuperbotHost,
  loadSuperbotSnapshot,
  sendSuperbotCommand,
  subscribeSuperbotChanged,
  type SuperbotCommand,
  type SuperbotSnapshot,
} from '../superbot/client'
import { PREF_SUPERBOT_TASK_DEBUG, useBoolPreference } from '../../preferences/flags'
import { Card, Empty } from './SettingsPrimitives'

type PanelState = 'unavailable' | 'loading' | 'error' | 'ready'

function PanelRow({
  title,
  sub,
  hintId,
  children,
}: {
  title: string
  sub: string
  hintId?: string
  children: ReactNode
}) {
  return (
    <div className="st-row">
      <div className="st-row-main">
        <div className="st-row-title">{title}</div>
        <div className="st-row-sub" id={hintId}>
          {sub}
        </div>
      </div>
      <div className="st-row-control">{children}</div>
    </div>
  )
}

export default function SuperbotSettingsPanel({ sample }: { sample: boolean }) {
  const { t } = useI18n()
  const [taskDebug, setTaskDebug] = useBoolPreference(PREF_SUPERBOT_TASK_DEBUG, false)
  const [snapshot, setSnapshot] = useState<SuperbotSnapshot | null>(null)
  const [loading, setLoading] = useState(true)
  const [loadError, setLoadError] = useState<string | null>(null)
  const [actionError, setActionError] = useState<string | null>(null)
  const [pending, setPending] = useState<Record<string, boolean>>({})
  // `null` means the field shows the host value directly; any edit pins the
  // typed string until a new host idle value arrives.
  const [idleDraft, setIdleDraft] = useState<string | null>(null)
  const [idleError, setIdleError] = useState(false)
  const mountedRef = useRef(true)
  const hasSnapshotRef = useRef(false)
  const seqRef = useRef(0)
  const appliedSeqRef = useRef(0)
  const pendingRef = useRef<Set<string>>(new Set())

  const hostAvailable = !sample && hasSuperbotHost()

  const commitSnapshot = useCallback((token: number, next: SuperbotSnapshot): boolean => {
    if (!mountedRef.current || token < appliedSeqRef.current) return false
    appliedSeqRef.current = token
    hasSnapshotRef.current = true
    setSnapshot(next)
    setLoadError(null)
    setActionError(null)
    return true
  }, [])

  const refresh = useCallback(async () => {
    if (!mountedRef.current || !hostAvailable) return
    const token = ++seqRef.current
    if (!hasSnapshotRef.current) {
      setLoading(true)
      setLoadError(null)
    }
    try {
      const next = await loadSuperbotSnapshot()
      if (commitSnapshot(token, next)) setLoading(false)
    } catch (error) {
      if (!mountedRef.current || token < appliedSeqRef.current) return
      appliedSeqRef.current = token
      setLoadError(describeSuperbotError(error))
      setLoading(false)
    }
  }, [commitSnapshot, hostAvailable])

  useEffect(() => {
    mountedRef.current = true
    if (!hostAvailable) return
    void refresh()
    return () => {
      mountedRef.current = false
    }
  }, [hostAvailable, refresh])

  useEffect(() => {
    if (!hostAvailable) return
    let disposed = false
    let stop: (() => void) | null = null
    void subscribeSuperbotChanged(() => {
      void refresh()
    })
      .then((unsubscribe) => {
        if (disposed) unsubscribe()
        else stop = unsubscribe
      })
      .catch(() => {
        // Hosts without the event bridge still work through explicit reads.
      })
    return () => {
      disposed = true
      stop?.()
    }
  }, [hostAvailable, refresh])

  useEffect(() => {
    setIdleDraft(null)
  }, [snapshot?.idleMinutes])

  const idleValue = idleDraft ?? (snapshot ? String(snapshot.idleMinutes) : '')

  const sendCommand = useCallback(
    async (key: string, command: SuperbotCommand) => {
      if (pendingRef.current.has(key)) return false
      pendingRef.current.add(key)
      setPending((current) => ({ ...current, [key]: true }))
      const token = ++seqRef.current
      try {
        const next = await sendSuperbotCommand(command)
        commitSnapshot(token, next)
        return true
      } catch (error) {
        if (mountedRef.current) {
          setActionError(
            t('superbot.actionFailed', { message: describeSuperbotError(error) }),
          )
        }
        return false
      } finally {
        pendingRef.current.delete(key)
        if (mountedRef.current) {
          setPending((current) => {
            const next = { ...current }
            delete next[key]
            return next
          })
        }
      }
    },
    [commitSnapshot, t],
  )

  const toggleEnabled = () => {
    if (!snapshot || pendingRef.current.has('enable')) return
    void sendCommand('enable', { type: 'configure', enabled: !snapshot.enabled })
  }

  const toggleProactive = () => {
    if (!snapshot || !snapshot.enabled || pendingRef.current.has('proactive')) return
    void sendCommand('proactive', { type: 'configure', proactive: !snapshot.proactive })
  }

  const toggleProactiveReply = () => {
    if (
      !snapshot ||
      !snapshot.enabled ||
      !snapshot.proactive ||
      pendingRef.current.has('proactiveAutoReply')
    ) {
      return
    }
    void sendCommand('proactiveAutoReply', {
      type: 'configure',
      proactiveAutoReply: !snapshot.proactiveAutoReply,
    })
  }

  const submitIdle = () => {
    if (!snapshot || !snapshot.enabled || pendingRef.current.has('idle')) return
    const raw = idleValue.trim()
    const value = Number(raw)
    if (!raw || !Number.isInteger(value) || value < 1 || value > 1440) {
      setIdleError(true)
      return
    }
    setIdleError(false)
    void sendCommand('idle', { type: 'configure', idleMinutes: value })
  }

  const unavailable = !hostAvailable
  const state: PanelState = unavailable
    ? 'unavailable'
    : loadError !== null
      ? 'error'
      : loading && snapshot === null
        ? 'loading'
        : snapshot
          ? 'ready'
          : 'loading'

  return (
    <div
      className="st-stack"
      data-testid="settings-superbot-panel"
      data-state={state}
      data-enabled={snapshot ? (snapshot.enabled ? 'true' : 'false') : 'unknown'}
    >
      {actionError ? (
        <div
          className="st-notice-bar is-error"
          role="alert"
          data-testid="settings-superbot-action-error"
        >
          <Icon name="alert" size={12} />
          <span className="st-notice-text">{actionError}</span>
        </div>
      ) : null}
      <Card
        title={t('settings.superbot.title')}
        sub={t('settings.superbot.sub')}
        testId="settings-superbot-card"
      >
        {unavailable ? (
          <Empty text={t('settings.superbot.unavailable')} testId="settings-superbot-unavailable" />
        ) : loadError !== null ? (
          <div className="st-empty" role="alert" data-testid="settings-superbot-error">
            <p>{t('superbot.readFailed', { message: loadError })}</p>
            <button
              type="button"
              className="st-btn st-btn-sm"
              data-testid="settings-superbot-retry"
              onClick={() => void refresh()}
            >
              <Icon name="refresh" size={12} />
              {t('superbot.retry')}
            </button>
          </div>
        ) : loading && snapshot === null ? (
          <div className="st-empty" role="status" data-testid="settings-superbot-loading">
            {t('superbot.loading')}
          </div>
        ) : snapshot ? (
          <div className="st-rows">
            <PanelRow title={t('superbot.enable')} sub={t('superbot.disabled.body')}>
              <button
                type="button"
                className="st-switch"
                role="switch"
                aria-checked={snapshot.enabled}
                aria-label={t('superbot.enable')}
                data-testid="settings-superbot-enabled"
                disabled={Boolean(pending['enable'])}
                onClick={toggleEnabled}
              >
                <span />
              </button>
            </PanelRow>
            <PanelRow
              title={t('superbot.proactive.label')}
              sub={t('superbot.proactive.hint')}
              hintId="settings-superbot-proactive-hint"
            >
              <button
                type="button"
                className="st-switch"
                role="switch"
                aria-checked={snapshot.proactive}
                aria-label={t('superbot.proactive.label')}
                aria-describedby="settings-superbot-proactive-hint"
                data-testid="settings-superbot-proactive"
                disabled={!snapshot.enabled || Boolean(pending['proactive'])}
                onClick={toggleProactive}
              >
                <span />
              </button>
            </PanelRow>
            <PanelRow
              title={t('superbot.proactiveReply.label')}
              sub={t('superbot.proactiveReply.hint')}
              hintId="settings-superbot-proactive-reply-hint"
            >
              <button
                type="button"
                className="st-switch"
                role="switch"
                aria-checked={snapshot.proactiveAutoReply}
                aria-label={t('superbot.proactiveReply.label')}
                aria-describedby="settings-superbot-proactive-reply-hint"
                data-testid="settings-superbot-proactive-reply"
                disabled={
                  !snapshot.enabled ||
                  !snapshot.proactive ||
                  Boolean(pending['proactiveAutoReply'])
                }
                onClick={toggleProactiveReply}
              >
                <span />
              </button>
            </PanelRow>
            <form
              className="st-row"
              data-testid="settings-superbot-idle-form"
              noValidate
              onSubmit={(event: FormEvent) => {
                event.preventDefault()
                submitIdle()
              }}
            >
              <div className="st-row-main">
                <label htmlFor="settings-superbot-idle-input" className="st-row-title">
                  {t('superbot.idle.label')}
                </label>
                {idleError ? (
                  <p
                    className="st-row-sub settings-superbot-idle-error"
                    role="alert"
                    data-testid="settings-superbot-idle-error"
                  >
                    {t('superbot.idle.invalid')}
                  </p>
                ) : null}
              </div>
              <div className="st-row-control">
                <input
                  id="settings-superbot-idle-input"
                  className="st-input st-input-sm settings-superbot-idle"
                  type="number"
                  min={1}
                  max={1440}
                  step={1}
                  data-testid="settings-superbot-idle-input"
                  value={idleValue}
                  disabled={!snapshot.enabled || Boolean(pending['idle'])}
                  aria-invalid={idleError}
                  onChange={(event) => {
                    setIdleError(false)
                    setIdleDraft(event.target.value)
                  }}
                />
                <button
                  type="submit"
                  className="st-btn st-btn-sm"
                  data-testid="settings-superbot-idle-apply"
                  disabled={!snapshot.enabled || Boolean(pending['idle'])}
                >
                  {t('superbot.idle.apply')}
                </button>
              </div>
            </form>
            <PanelRow
              title={t('superbot.taskDebug.label')}
              sub={t('superbot.taskDebug.hint')}
              hintId="settings-superbot-task-debug-hint"
            >
              <button
                type="button"
                className="st-switch"
                role="switch"
                aria-checked={taskDebug}
                aria-label={t('superbot.taskDebug.label')}
                aria-describedby="settings-superbot-task-debug-hint"
                data-testid="settings-superbot-task-debug"
                onClick={() => setTaskDebug(!taskDebug)}
              >
                <span />
              </button>
            </PanelRow>
          </div>
        ) : null}
      </Card>
    </div>
  )
}
