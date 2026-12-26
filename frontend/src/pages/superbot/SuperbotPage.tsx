// The independent Super Bot timeline.
//
// One page, one timeline. The host owns state and authorizations; this page
// only reads snapshots, sends explicit commands, shows read/command failures
// and hands browser control back when the page is hidden, blurred or unmounted.
// It never polls while disabled and never collects keystroke contents.

import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type FormEvent,
  type KeyboardEvent,
} from 'react'
import { useI18n } from '../../i18n/LanguageProvider'
import type { Language, MessageKey } from '../../i18n/catalogue'
import {
  BROWSER_SHOW_EVENT,
  BROWSER_TABS_EVENT,
  isTauriHost,
  listenHost,
  type BrowserShowPayload,
} from '../../host/tauri'
import {
  browserAction,
  browserBounds,
  browserClose,
  browserOpen,
  browserScroll,
  browserTabClose,
  browserTabNew,
  browserTabSelect,
  browserTabs as fetchBrowserTabs,
  type BrowserTabInfo,
  type BrowserTabsState,
} from '../../chat/client'
import { browserPaneMode } from '../chat/browserPane'
import { LiveBrowser } from '../chat/ChatRail'
import { useSendShortcut } from '../../preferences/flags'
import { SUPERBOT_ROUTE } from '../../shell/routes'
import {
  describeSuperbotError,
  loadSuperbotSnapshot,
  sendSuperbotCommand,
  subscribeSuperbotChanged,
  type SuperbotCommand,
  type SuperbotSnapshot,
  type SuperbotTask,
} from './client'
import './superbot.css'

/** Minimum interval between `{type:'activity'}` timestamps while proactive is on. */
export const ACTIVITY_THROTTLE_MS = 30_000

type ReadFailure = { kind: 'host' } | { kind: 'error'; message: string }

const ROLE_KEYS: Record<SuperbotSnapshot['messages'][number]['role'], MessageKey> = {
  user: 'superbot.role.user',
  assistant: 'superbot.role.assistant',
  followup: 'superbot.role.followup',
  system: 'superbot.role.system',
}

const TASK_KIND_KEYS: Record<SuperbotTask['kind'], MessageKey> = {
  browser: 'superbot.task.kind.browser',
  action: 'superbot.task.kind.action',
  subagent: 'superbot.task.kind.subagent',
}

const TASK_STATUS_KEYS: Record<string, MessageKey> = {
  queued: 'superbot.task.status.queued',
  running: 'superbot.task.status.running',
  awaiting_approval: 'superbot.task.status.awaiting_approval',
  completed: 'superbot.task.status.completed',
  failed: 'superbot.task.status.failed',
  stopped: 'superbot.task.status.stopped',
  handoff: 'superbot.task.status.handoff',
}

const ACTION_LIVE_STATUSES = ['queued', 'running', 'awaiting_approval']
const BROWSER_LIVE_STATUSES = ['queued', 'running']

function isLiveTask(task: SuperbotTask): boolean {
  return task.kind === 'browser'
    ? BROWSER_LIVE_STATUSES.includes(task.status)
    : ACTION_LIVE_STATUSES.includes(task.status)
}

function isLiveBrowserTask(task: SuperbotTask): boolean {
  return task.kind === 'browser' && BROWSER_LIVE_STATUSES.includes(task.status)
}

function formatClock(at: number, language: Language): string {
  const date = new Date(at)
  if (Number.isNaN(date.getTime())) return ''
  return date.toLocaleTimeString(language, { hour: '2-digit', minute: '2-digit' })
}

function formatRemaining(remainingMs: number): string {
  const totalSeconds = Math.max(0, Math.floor(remainingMs / 1000))
  const minutes = Math.floor(totalSeconds / 60)
  const seconds = totalSeconds % 60
  return `${minutes}:${String(seconds).padStart(2, '0')}`
}

type RunCommand = (key: string | null, command: SuperbotCommand) => Promise<boolean>

function TaskCard({
  task,
  pending,
  onCommand,
  t,
}: {
  task: SuperbotTask
  pending: Record<string, boolean>
  onCommand: RunCommand
  t: (key: MessageKey, params?: Record<string, string | number>) => string
}) {
  const [planOpen, setPlanOpen] = useState(false)
  const [steerText, setSteerText] = useState('')
  const plan = task.plan ?? []
  const live = isLiveTask(task)
  const liveBrowser = isLiveBrowserTask(task)
  const statusKey = TASK_STATUS_KEYS[task.status]
  const statusLabel = statusKey ? t(statusKey) : t('superbot.task.status.unknown', { status: task.status })
  const interrupted = task.detail.includes('interrupted by restart')
  const steerKey = `steer:${task.id}`

  const submitSteer = async () => {
    if (!steerText.trim()) return
    const ok = await onCommand(steerKey, { type: 'steer', taskId: task.id, text: steerText })
    if (ok) setSteerText('')
  }

  return (
    <article
      className={`sb-task${live ? ' is-live' : ''}`}
      data-testid={`superbot-task-${task.id}`}
      data-status={task.status}
    >
      <header className="sb-task-head">
        <h3>{task.title}</h3>
        <span className="sb-task-badges">
          <span className="sb-badge">{t(TASK_KIND_KEYS[task.kind])}</span>
          <span className={`sb-badge sb-status-${task.status}`} data-testid={`superbot-task-status-${task.id}`}>
            {statusLabel}
          </span>
        </span>
      </header>
      {task.detail ? <p className="sb-task-detail selectable">{task.detail}</p> : null}
      {interrupted ? (
        <p className="sb-task-interrupted" data-testid={`superbot-task-interrupted-${task.id}`}>
          {t('superbot.task.interrupted')}
        </p>
      ) : null}
      {task.step !== undefined ? (
        <p className="sb-task-progress" data-testid={`superbot-task-progress-${task.id}`}>
          {plan.length > 0
            ? t('superbot.task.progress', { step: task.step, total: plan.length })
            : t('superbot.task.step', { step: task.step })}
        </p>
      ) : null}
      {task.tabId ? (
        <p className="sb-task-tab" data-testid={`superbot-task-tab-${task.id}`}>
          {t('superbot.task.tab', { tabId: task.tabId })}
        </p>
      ) : null}
      {plan.length > 0 ? (
        <div className="sb-plan">
          <button
            type="button"
            className="sb-plan-toggle"
            aria-expanded={planOpen}
            data-testid={`superbot-plan-toggle-${task.id}`}
            onClick={() => setPlanOpen((open) => !open)}
          >
            {t('superbot.task.plan', { count: plan.length })}
          </button>
          {planOpen ? (
            <ol className="sb-plan-list" data-testid={`superbot-plan-${task.id}`}>
              {plan.map((step, index) => (
                <li
                  key={`${task.id}-step-${index}`}
                  className={task.step === index + 1 ? 'is-current' : ''}
                >
                  {step}
                </li>
              ))}
            </ol>
          ) : null}
        </div>
      ) : null}
      {live ? (
        <div className="sb-task-actions">
          {liveBrowser ? (
            <form
              className="sb-steer"
              onSubmit={(event: FormEvent) => {
                event.preventDefault()
                void submitSteer()
              }}
            >
              <input
                type="text"
                className="sb-input"
                data-testid={`superbot-steer-input-${task.id}`}
                aria-label={t('superbot.task.steerPlaceholder')}
                placeholder={t('superbot.task.steerPlaceholder')}
                value={steerText}
                disabled={Boolean(pending[steerKey])}
                onChange={(event) => setSteerText(event.target.value)}
              />
              <button
                type="submit"
                className="sb-btn sb-btn-sm"
                data-testid={`superbot-steer-${task.id}`}
                disabled={!steerText.trim() || Boolean(pending[steerKey])}
              >
                {t('superbot.task.steerSend')}
              </button>
            </form>
          ) : null}
          <div className="sb-task-buttons">
            {liveBrowser ? (
              <button
                type="button"
                className="sb-btn sb-btn-sm"
                data-testid={`superbot-handoff-${task.id}`}
                disabled={Boolean(pending[`handoff:${task.id}`])}
                onClick={() => void onCommand(`handoff:${task.id}`, { type: 'handoff', taskId: task.id })}
              >
                {t('superbot.task.handoff')}
              </button>
            ) : null}
            <button
              type="button"
              className="sb-btn sb-btn-sm sb-btn-danger"
              data-testid={`superbot-stop-${task.id}`}
              disabled={Boolean(pending[`stop:${task.id}`])}
              onClick={() => void onCommand(`stop:${task.id}`, { type: 'stop', taskId: task.id })}
            >
              {t('superbot.task.stop')}
            </button>
          </div>
        </div>
      ) : null}
    </article>
  )
}

export default function SuperbotPage() {
  const { t, language } = useI18n()
  const [sendShortcut] = useSendShortcut()
  const [snapshot, setSnapshot] = useState<SuperbotSnapshot | null>(null)
  const [loading, setLoading] = useState(true)
  const [readFailure, setReadFailure] = useState<ReadFailure | null>(null)
  const [actionFailure, setActionFailure] = useState<string | null>(null)
  const [pending, setPending] = useState<Record<string, boolean>>({})
  const [composer, setComposer] = useState('')
  const [idleDraft, setIdleDraft] = useState('')
  const [idleError, setIdleError] = useState(false)
  const [now, setNow] = useState(() => Date.now())
  const [browserPaneOpen, setBrowserPaneOpen] = useState(false)
  const [browserTabs, setBrowserTabs] = useState<BrowserTabInfo[]>([])
  const [browserActiveId, setBrowserActiveId] = useState<string | null>(null)
  const [browserUrl, setBrowserUrl] = useState('')
  const browserTabsRef = useRef<BrowserTabInfo[]>([])
  const browserActiveIdRef = useRef<string | null>(null)
  const localTabSeqRef = useRef(0)
  browserTabsRef.current = browserTabs
  browserActiveIdRef.current = browserActiveId

  const mountedRef = useRef(true)
  const seqRef = useRef(0)
  const appliedSeqRef = useRef(0)
  const hasSnapshotRef = useRef(false)
  const pendingRef = useRef<Set<string>>(new Set())

  const commitSnapshot = useCallback((token: number, next: SuperbotSnapshot): boolean => {
    if (!mountedRef.current || token < appliedSeqRef.current) return false
    appliedSeqRef.current = token
    hasSnapshotRef.current = true
    setSnapshot(next)
    setReadFailure(null)
    return true
  }, [])

  const refresh = useCallback(async () => {
    if (!mountedRef.current) return
    if (!isTauriHost()) {
      appliedSeqRef.current = ++seqRef.current
      setLoading(false)
      setReadFailure({ kind: 'host' })
      return
    }
    const token = ++seqRef.current
    if (!hasSnapshotRef.current) setLoading(true)
    try {
      const next = await loadSuperbotSnapshot()
      if (!mountedRef.current) return
      commitSnapshot(token, next)
      setLoading(false)
    } catch (error) {
      if (!mountedRef.current || token < appliedSeqRef.current) return
      appliedSeqRef.current = token
      setReadFailure({ kind: 'error', message: describeSuperbotError(error) })
      setLoading(false)
    }
  }, [commitSnapshot])

  useEffect(() => {
    mountedRef.current = true
    void refresh()
    return () => {
      mountedRef.current = false
    }
  }, [refresh])

  useEffect(() => {
    if (!isTauriHost()) return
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
  }, [refresh])

  const sendCommand = useCallback<RunCommand>(
    async (key, command) => {
      if (key !== null) {
        if (pendingRef.current.has(key)) return false
        pendingRef.current.add(key)
        setPending((current) => ({ ...current, [key]: true }))
      }
      const token = ++seqRef.current
      try {
        const next = await sendSuperbotCommand(command)
        if (mountedRef.current) {
          commitSnapshot(token, next)
          setActionFailure(null)
        }
        return true
      } catch (error) {
        if (mountedRef.current) setActionFailure(describeSuperbotError(error))
        return false
      } finally {
        if (key !== null) {
          pendingRef.current.delete(key)
          if (mountedRef.current) {
            setPending((current) => {
              const next = { ...current }
              delete next[key]
              return next
            })
          }
        }
      }
    },
    [commitSnapshot],
  )

  const commitBrowserTabs = useCallback(
    (tabs: BrowserTabInfo[], activeId: string | null) => {
      const normalized = tabs.map((tab) => ({ ...tab, active: tab.id === activeId }))
      browserTabsRef.current = normalized
      browserActiveIdRef.current = activeId
      setBrowserTabs(normalized)
      setBrowserActiveId(activeId)
      const active = normalized.find((tab) => tab.id === activeId)
      setBrowserUrl(active?.url ?? '')
    },
    [],
  )

  const applyBrowserTabs = useCallback(
    (state: unknown): boolean => {
      if (!state || typeof state !== 'object') return false
      const payload = state as { tabs?: unknown; activeId?: unknown }
      if (!Array.isArray(payload.tabs)) return false
      const tabs: BrowserTabInfo[] = []
      for (const entry of payload.tabs) {
        if (!entry || typeof entry !== 'object') continue
        const raw = entry as Record<string, unknown>
        if (typeof raw.id !== 'string') continue
        tabs.push({
          id: raw.id,
          url: typeof raw.url === 'string' ? raw.url : '',
          title: typeof raw.title === 'string' ? raw.title : '',
          active: raw.active === true,
        })
      }
      const activeId =
        typeof payload.activeId === 'string'
          ? payload.activeId
          : (tabs.find((tab) => tab.active)?.id ?? null)
      commitBrowserTabs(tabs, activeId)
      return true
    },
    [commitBrowserTabs],
  )

  const refreshBrowserTabs = useCallback(() => {
    if (!isTauriHost() || browserPaneMode() !== 'native') return
    void fetchBrowserTabs()
      .then((state) => {
        applyBrowserTabs(state)
      })
      .catch(() => undefined)
  }, [applyBrowserTabs])

  const openLocalBrowserUrl = useCallback(
    (url: string, tabId?: string) => {
      const current = browserTabsRef.current
      if (tabId) {
        const exists = current.some((tab) => tab.id === tabId)
        const next = exists
          ? current.map((tab) => (tab.id === tabId ? { ...tab, url, title: '' } : tab))
          : [
              ...current.map((tab) => ({ ...tab, active: false })),
              { id: tabId, url, title: '', active: true },
            ]
        commitBrowserTabs(next, tabId)
        return
      }
      const activeId = browserActiveIdRef.current
      const active =
        current.find((tab) => tab.id === activeId) ??
        current.find((tab) => tab.active) ??
        current[0]
      if (active) {
        commitBrowserTabs(
          current.map((tab) => (tab.id === active.id ? { ...tab, url, title: '' } : tab)),
          active.id,
        )
        return
      }
      const id = `local-${++localTabSeqRef.current}`
      commitBrowserTabs([{ id, url, title: '', active: true }], id)
    },
    [commitBrowserTabs],
  )

  const removeLocalBrowserTab = useCallback(
    (id: string) => {
      const current = browserTabsRef.current
      const index = current.findIndex((tab) => tab.id === id)
      if (index < 0) return
      const remaining = current.filter((tab) => tab.id !== id)
      const activeId = browserActiveIdRef.current
      let nextActive = activeId
      if (activeId === id) {
        const next = remaining[Math.min(index, remaining.length - 1)] ?? remaining[0] ?? null
        nextActive = next?.id ?? null
      }
      commitBrowserTabs(remaining, nextActive)
    },
    [commitBrowserTabs],
  )

  const browserControl = useMemo(
    () => ({
      open: (url: string) => {
        openLocalBrowserUrl(url)
        if (browserPaneMode() === 'iframe') return
        void browserOpen(url).catch((cause: unknown) =>
          setActionFailure(describeSuperbotError(cause)),
        )
      },
      close: () => {
        commitBrowserTabs([], null)
        if (browserPaneMode() === 'iframe') return
        void browserClose().catch(() => undefined)
      },
      action: (method: 'back' | 'forward' | 'reload') => {
        if (browserPaneMode() === 'iframe') return
        void browserAction(method).catch(() => undefined)
      },
      scroll: (dy: number) => {
        if (browserPaneMode() === 'iframe') return
        void browserScroll(dy).catch(() => undefined)
      },
      bounds: (rect: { x: number; y: number; w: number; h: number }) => {
        if (browserPaneMode() === 'iframe') return
        void browserBounds(rect).catch(() => undefined)
      },
    }),
    [commitBrowserTabs, openLocalBrowserUrl],
  )

  const newBrowserTab = useCallback(() => {
    if (browserPaneMode() === 'iframe') {
      const id = `local-${++localTabSeqRef.current}`
      commitBrowserTabs(
        [...browserTabsRef.current, { id, url: '', title: '', active: true }],
        id,
      )
      return
    }
    void browserTabNew()
      .then((state) => {
        if (!applyBrowserTabs(state)) {
          const id = `local-${++localTabSeqRef.current}`
          commitBrowserTabs(
            [...browserTabsRef.current, { id, url: '', title: '', active: true }],
            id,
          )
        }
      })
      .catch((cause: unknown) => setActionFailure(describeSuperbotError(cause)))
  }, [applyBrowserTabs, commitBrowserTabs])

  const selectBrowserTab = useCallback(
    (id: string) => {
      if (browserPaneMode() === 'iframe') {
        const current = browserTabsRef.current
        if (current.some((tab) => tab.id === id)) commitBrowserTabs(current, id)
        return
      }
      void browserTabSelect(id)
        .then((state) => {
          if (!applyBrowserTabs(state)) {
            const current = browserTabsRef.current
            if (current.some((tab) => tab.id === id)) commitBrowserTabs(current, id)
          }
        })
        .catch((cause: unknown) => setActionFailure(describeSuperbotError(cause)))
    },
    [applyBrowserTabs, commitBrowserTabs],
  )

  const closeBrowserTab = useCallback(
    (id: string) => {
      if (browserPaneMode() === 'iframe') {
        removeLocalBrowserTab(id)
        return
      }
      void browserTabClose(id)
        .then((state) => {
          if (!applyBrowserTabs(state)) removeLocalBrowserTab(id)
        })
        .catch((cause: unknown) => setActionFailure(describeSuperbotError(cause)))
    },
    [applyBrowserTabs, removeLocalBrowserTab],
  )

  // Activity is a coarse timestamp only, and only while enabled + proactive.
  // The event payload is never read, so no keystroke or text content is sent.
  const activityActive = snapshot?.enabled === true && snapshot.proactive === true
  useEffect(() => {
    if (!activityActive) return
    let lastSent = 0
    const onActivity = () => {
      const timestamp = Date.now()
      if (lastSent !== 0 && timestamp - lastSent < ACTIVITY_THROTTLE_MS) return
      lastSent = timestamp
      void sendCommand(null, { type: 'activity' })
    }
    const events: Array<keyof WindowEventMap> = ['pointerdown', 'keydown', 'wheel', 'touchstart']
    for (const event of events) {
      window.addEventListener(event, onActivity, { capture: true, passive: true })
    }
    return () => {
      for (const event of events) {
        window.removeEventListener(event, onActivity, { capture: true })
      }
    }
  }, [activityActive, sendCommand])

  // Browser control belongs to the page only while it is focused and visible.
  // Disabling releases work through configure; unmounting releases browser
  // control without sending anything while the feature is already disabled.
  const enabled = snapshot?.enabled === true
  const enabledRef = useRef(enabled)
  enabledRef.current = enabled

  // The right-side browser pane is host-owned: the runtime's `browser-show`
  // event opens it, and its reported rect is what lets the host attach the
  // dedicated isolated child webview. Disabled pages register no browser
  // listeners and issue no browser host commands.
  useEffect(() => {
    if (!enabled || !isTauriHost()) return
    let disposed = false
    let stopShow: (() => void) | null = null
    let stopTabs: (() => void) | null = null
    void listenHost<BrowserShowPayload>(BROWSER_SHOW_EVENT, (payload) => {
      const url = typeof payload?.url === 'string' ? payload.url : ''
      if (!url) return
      const tabId = typeof payload?.tabId === 'string' && payload.tabId ? payload.tabId : undefined
      setBrowserPaneOpen(true)
      openLocalBrowserUrl(url, tabId)
      if (browserPaneMode() === 'native') refreshBrowserTabs()
    })
      .then((unlisten) => {
        if (disposed) unlisten()
        else stopShow = unlisten
      })
      .catch(() => {
        // Hosts without the event bridge still show the pane for live tasks.
      })
    if (browserPaneMode() === 'native') {
      void listenHost<BrowserTabsState>(BROWSER_TABS_EVENT, (payload) => {
        if (!disposed) applyBrowserTabs(payload)
      })
        .then((unlisten) => {
          if (disposed) unlisten()
          else stopTabs = unlisten
        })
        .catch(() => undefined)
      refreshBrowserTabs()
    }
    return () => {
      disposed = true
      stopShow?.()
      stopTabs?.()
    }
  }, [enabled, openLocalBrowserUrl, refreshBrowserTabs, applyBrowserTabs])

  useEffect(() => {
    if (!enabled) return
    let focused = true
    let last: boolean | null = null
    const pageVisible = () =>
      typeof document.visibilityState === 'string' ? document.visibilityState !== 'hidden' : true
    const active = () => focused && pageVisible()
    const sync = (next: boolean) => {
      if (next === last) return
      last = next
      void sendCommand(null, { type: 'visible', visible: next })
    }
    sync(active())
    const onFocus = () => {
      focused = true
      sync(active())
    }
    const onBlur = () => {
      focused = false
      sync(false)
    }
    const onVisibility = () => sync(active())
    window.addEventListener('focus', onFocus)
    window.addEventListener('blur', onBlur)
    document.addEventListener('visibilitychange', onVisibility)
    return () => {
      window.removeEventListener('focus', onFocus)
      window.removeEventListener('blur', onBlur)
      document.removeEventListener('visibilitychange', onVisibility)
      if (enabledRef.current && last !== false) {
        void sendCommand(null, { type: 'visible', visible: false })
      }
    }
  }, [enabled, sendCommand])

  useEffect(() => {
    if (snapshot) setIdleDraft(String(snapshot.idleMinutes))
  }, [snapshot?.idleMinutes])

  const approvalCount = snapshot?.approvals.length ?? 0
  useEffect(() => {
    if (approvalCount === 0) return
    setNow(Date.now())
    const timer = window.setInterval(() => setNow(Date.now()), 1000)
    return () => window.clearInterval(timer)
  }, [approvalCount])

  const toggleEnabled = () => {
    if (!snapshot || pendingRef.current.has('enable')) return
    void sendCommand('enable', { type: 'configure', enabled: !snapshot.enabled })
  }

  const submitIdle = () => {
    if (!snapshot?.enabled) return
    const value = Number(idleDraft)
    if (!Number.isInteger(value) || value < 1 || value > 1440) {
      setIdleError(true)
      return
    }
    setIdleError(false)
    void sendCommand('idle', { type: 'configure', idleMinutes: value })
  }

  const sendDraft = async () => {
    if (!snapshot?.enabled || !composer.trim()) return
    const ok = await sendCommand('send', { type: 'send', text: composer })
    if (ok && mountedRef.current) setComposer('')
  }

  const onComposerKeyDown = (event: KeyboardEvent<HTMLTextAreaElement>) => {
    if (event.key !== 'Enter' || event.nativeEvent.isComposing) return
    if (sendShortcut === 'enter') {
      if (event.shiftKey) return
      event.preventDefault()
      void sendDraft()
      return
    }
    if (event.ctrlKey || event.metaKey) {
      event.preventDefault()
      void sendDraft()
    }
  }

  // Running/queued browser tasks pin the pane open: the sub-agent must have a
  // visible right-side view to act on. A handed-off task is terminal for the
  // host, so the pane stays open only while the user keeps it open and may be
  // collapsed like any other pane.
  const browserTaskRunning =
    snapshot?.tasks.some(
      (task) =>
        task.kind === 'browser' && (task.status === 'queued' || task.status === 'running'),
    ) ?? false
  const showBrowserPane = enabled && (browserTaskRunning || browserPaneOpen)

  const pageState = snapshot
    ? readFailure
      ? 'stale'
      : snapshot.enabled
        ? 'enabled'
        : 'disabled'
    : readFailure
      ? 'error'
      : 'loading'

  return (
    <section
      id="route-page"
      className="sb-page"
      data-testid="superbot-page"
      data-state={pageState}
      data-enabled={snapshot ? (snapshot.enabled ? 'true' : 'false') : 'unknown'}
    >
      <span className="sb-sr-only" id="route-marker" data-testid="page-marker">
        {SUPERBOT_ROUTE.marker}
      </span>
      <header className="sb-head">
        <div className="sb-head-copy">
          <h1>{t('page.superbot.title')}</h1>
          <p className="sb-subtitle">{t('superbot.subtitle')}</p>
        </div>
        {snapshot ? (
          <div className="sb-head-actions">
            {snapshot.busy ? (
              <span className="sb-status-pill" role="status" data-testid="superbot-busy">
                {t('superbot.busy')}
              </span>
            ) : null}
            <button
              type="button"
              className={`sb-btn${snapshot.enabled ? '' : ' sb-btn-primary'}`}
              data-testid="superbot-enable-toggle"
              disabled={Boolean(pending['enable'])}
              onClick={toggleEnabled}
            >
              {snapshot.enabled ? t('superbot.disable') : t('superbot.enable')}
            </button>
          </div>
        ) : null}
      </header>

      {readFailure && snapshot === null ? (
        <div className="sb-alert sb-alert-danger" role="alert" data-testid="superbot-error">
          <span>
            {readFailure.kind === 'host'
              ? t('superbot.hostUnavailable')
              : t('superbot.readFailed', { message: readFailure.message })}
          </span>
          <button
            type="button"
            className="sb-btn sb-btn-sm"
            data-testid="superbot-retry"
            onClick={() => void refresh()}
          >
            {t('superbot.retry')}
          </button>
        </div>
      ) : null}

      {loading && snapshot === null && readFailure === null ? (
        <div className="sb-loading" role="status" data-testid="superbot-loading">
          {t('superbot.loading')}
        </div>
      ) : null}

      {snapshot !== null ? (
        <div className="sb-body">
          {readFailure !== null ? (
            <div className="sb-alert sb-alert-warn" role="alert" data-testid="superbot-error" data-stale="true">
              <span>
                {readFailure.kind === 'host'
                  ? t('superbot.hostUnavailable')
                  : t('superbot.refreshFailed', { message: readFailure.message })}
              </span>
              <button
                type="button"
                className="sb-btn sb-btn-sm"
                data-testid="superbot-retry"
                onClick={() => void refresh()}
              >
                {t('superbot.retry')}
              </button>
            </div>
          ) : null}

          {actionFailure !== null ? (
            <div className="sb-alert sb-alert-danger" role="alert" data-testid="superbot-action-error">
              <span>{t('superbot.actionFailed', { message: actionFailure })}</span>
              <button
                type="button"
                className="sb-btn sb-btn-sm sb-btn-ghost"
                aria-label={t('superbot.error.dismiss')}
                onClick={() => setActionFailure(null)}
              >
                {t('superbot.dismiss')}
              </button>
            </div>
          ) : null}

          {!snapshot.enabled ? (
            <div className="sb-banner" role="status" data-testid="superbot-disabled">
              <strong>{t('superbot.disabled.title')}</strong>
              <p>{t('superbot.disabled.body')}</p>
            </div>
          ) : null}

          <section className="sb-settings" aria-labelledby="sb-settings-title">
            <h2 id="sb-settings-title">{t('superbot.settings.title')}</h2>
            <div className="sb-setting-row">
              <div className="sb-setting-copy">
                <span id="sb-proactive-label" className="sb-setting-label">
                  {t('superbot.proactive.label')}
                </span>
                <p id="sb-proactive-hint" className="sb-hint">
                  {t('superbot.proactive.hint')}
                </p>
              </div>
              <button
                id="sb-proactive-switch"
                type="button"
                role="switch"
                className={`sb-switch${snapshot.proactive ? ' is-on' : ''}`}
                aria-checked={snapshot.proactive}
                aria-labelledby="sb-proactive-label"
                aria-describedby="sb-proactive-hint"
                data-testid="superbot-proactive-toggle"
                disabled={!snapshot.enabled || Boolean(pending['proactive'])}
                onClick={() => {
                  if (pendingRef.current.has('proactive')) return
                  void sendCommand('proactive', { type: 'configure', proactive: !snapshot.proactive })
                }}
              >
                <span aria-hidden="true" />
              </button>
            </div>
            <form
              className="sb-setting-row sb-idle-form"
              data-testid="superbot-idle-form"
              noValidate
              onSubmit={(event: FormEvent) => {
                event.preventDefault()
                submitIdle()
              }}
            >
              <div className="sb-setting-copy">
                <label htmlFor="sb-idle-input" className="sb-setting-label">
                  {t('superbot.idle.label')}
                </label>
              </div>
              <div className="sb-idle-controls">
                <input
                  id="sb-idle-input"
                  className="sb-input sb-input-number"
                  type="number"
                  min={1}
                  max={1440}
                  step={1}
                  data-testid="superbot-idle-input"
                  value={idleDraft}
                  disabled={!snapshot.enabled || Boolean(pending['idle'])}
                  aria-invalid={idleError}
                  onChange={(event) => {
                    setIdleError(false)
                    setIdleDraft(event.target.value)
                  }}
                />
                <button
                  type="submit"
                  className="sb-btn sb-btn-sm"
                  disabled={!snapshot.enabled || Boolean(pending['idle'])}
                >
                  {t('superbot.idle.apply')}
                </button>
              </div>
              {idleError ? (
                <p className="sb-error-inline" role="alert" data-testid="superbot-idle-error">
                  {t('superbot.idle.invalid')}
                </p>
              ) : null}
            </form>
          </section>

          <div className={`sb-columns${showBrowserPane ? ' has-browser' : ''}`}>
            <section className="sb-panel sb-timeline" data-testid="superbot-timeline" aria-labelledby="sb-timeline-title">
              <h2 id="sb-timeline-title">{t('superbot.timeline.title')}</h2>
              {snapshot.messages.length === 0 ? (
                <p className="sb-empty" data-testid="superbot-timeline-empty">
                  {t('superbot.timeline.empty')}
                </p>
              ) : (
                <ol className="sb-messages">
                  {snapshot.messages.map((message) => (
                    <li
                      key={message.id}
                      className={`sb-message sb-message-${message.role}`}
                      data-role={message.role}
                      data-testid={`superbot-message-${message.id}`}
                    >
                      <div className="sb-message-meta">
                        <span className="sb-role">{t(ROLE_KEYS[message.role])}</span>
                        <time dateTime={new Date(message.at).toISOString()}>
                          {formatClock(message.at, language)}
                        </time>
                      </div>
                      <p className="sb-message-text selectable">{message.text}</p>
                    </li>
                  ))}
                </ol>
              )}

              <form
                className="sb-composer"
                data-testid="superbot-composer-form"
                onSubmit={(event: FormEvent) => {
                  event.preventDefault()
                  void sendDraft()
                }}
              >
                <label className="sb-sr-only" htmlFor="sb-composer">
                  {t('superbot.composer.label')}
                </label>
                <textarea
                  id="sb-composer"
                  className="sb-composer-input selectable"
                  data-testid="superbot-composer"
                  rows={2}
                  value={composer}
                  placeholder={snapshot.enabled ? t('superbot.composer.placeholder') : t('superbot.send.disabledHint')}
                  onChange={(event) => setComposer(event.target.value)}
                  onKeyDown={onComposerKeyDown}
                />
                <div className="sb-composer-bar">
                  {!snapshot.enabled ? (
                    <span className="sb-hint" data-testid="superbot-send-hint">
                      {t('superbot.send.disabledHint')}
                    </span>
                  ) : (
                    <span className="sb-hint">{t('superbot.composer.hint')}</span>
                  )}
                  <button
                    type="submit"
                    className="sb-btn sb-btn-primary"
                    data-testid="superbot-send"
                    disabled={!snapshot.enabled || !composer.trim() || Boolean(pending['send'])}
                  >
                    {t('superbot.send')}
                  </button>
                </div>
              </form>
            </section>

            <div className="sb-side">
              <section className="sb-panel sb-tasks" data-testid="superbot-tasks" aria-labelledby="sb-tasks-title">
                <header className="sb-panel-head">
                  <h2 id="sb-tasks-title">{t('superbot.tasks.title')}</h2>
                  {snapshot.enabled ? (
                    <button
                      type="button"
                      className="sb-btn sb-btn-sm sb-btn-danger"
                      data-testid="superbot-stop-all"
                      disabled={!snapshot.tasks.some(isLiveTask) || Boolean(pending['stop-all'])}
                      onClick={() => void sendCommand('stop-all', { type: 'stop' })}
                    >
                      {t('superbot.task.stopAll')}
                    </button>
                  ) : null}
                </header>
                {snapshot.tasks.length === 0 ? (
                  <p className="sb-empty" data-testid="superbot-tasks-empty">
                    {t('superbot.tasks.empty')}
                  </p>
                ) : (
                  <div className="sb-task-list">
                    {snapshot.tasks.map((task) => (
                      <TaskCard key={task.id} task={task} pending={pending} onCommand={sendCommand} t={t} />
                    ))}
                  </div>
                )}
              </section>

              {snapshot.approvals.length > 0 ? (
                <section
                  className="sb-panel sb-approvals"
                  data-testid="superbot-approvals"
                  aria-labelledby="sb-approvals-title"
                >
                  <h2 id="sb-approvals-title">{t('superbot.approvals.title')}</h2>
                  {snapshot.approvals.map((approval) => {
                    const expired = now >= approval.expiresAt
                    const decideKey = `decide:${approval.id}`
                    return (
                      <article
                        key={approval.id}
                        className={`sb-approval${expired ? ' is-expired' : ''}`}
                        data-testid={`superbot-approval-${approval.id}`}
                        data-expired={expired ? 'true' : 'false'}
                      >
                        <h3>{approval.title}</h3>
                        <pre className="sb-approval-preview selectable">{approval.preview}</pre>
                        <p className="sb-approval-expiry">
                          <time dateTime={new Date(approval.expiresAt).toISOString()}>
                            {t('superbot.approval.expires', {
                              time: formatClock(approval.expiresAt, language),
                            })}
                          </time>
                        </p>
                        <p
                          className="sb-approval-remaining"
                          role="timer"
                          data-testid={`superbot-approval-remaining-${approval.id}`}
                        >
                          {expired
                            ? t('superbot.approval.expired')
                            : t('superbot.approval.remaining', {
                                remaining: formatRemaining(approval.expiresAt - now),
                              })}
                        </p>
                        <div className="sb-approval-actions">
                          <button
                            type="button"
                            className="sb-btn sb-btn-primary"
                            data-testid={`superbot-approve-${approval.id}`}
                            disabled={expired || Boolean(pending[decideKey])}
                            onClick={() =>
                              void sendCommand(decideKey, { type: 'decide', id: approval.id, approve: true })
                            }
                          >
                            {t('superbot.approval.approve')}
                          </button>
                          <button
                            type="button"
                            className="sb-btn sb-btn-danger"
                            data-testid={`superbot-reject-${approval.id}`}
                            disabled={expired || Boolean(pending[decideKey])}
                            onClick={() =>
                              void sendCommand(decideKey, { type: 'decide', id: approval.id, approve: false })
                            }
                          >
                            {t('superbot.approval.reject')}
                          </button>
                        </div>
                      </article>
                    )
                  })}
                  <p className="sb-hint">{t('superbot.approval.hint')}</p>
                </section>
              ) : null}
            </div>

            {showBrowserPane ? (
              <aside
                className="sb-panel sb-browser-panel"
                data-testid="superbot-browser-pane"
                aria-label={t('superbot.browser.title')}
              >
                <header className="sb-panel-head">
                  <h2>{t('superbot.browser.title')}</h2>
                  {browserTaskRunning ? null : (
                    <button
                      type="button"
                      className="sb-btn sb-btn-sm"
                      data-testid="superbot-browser-close"
                      onClick={() => setBrowserPaneOpen(false)}
                    >
                      {t('superbot.browser.close')}
                    </button>
                  )}
                </header>
                {browserTaskRunning ? (
                  <p className="sb-hint" data-testid="superbot-browser-hint">
                    {t('superbot.browser.activeHint')}
                  </p>
                ) : null}
                <div className="sb-browser-body">
                  <LiveBrowser
                    view={null}
                    browser={browserControl}
                    url={browserUrl}
                    browserTabs={browserTabs}
                    browserActiveId={browserActiveId}
                    onTabNew={newBrowserTab}
                    onTabSelect={selectBrowserTab}
                    onTabClose={closeBrowserTab}
                  />
                </div>
              </aside>
            ) : null}
          </div>
        </div>
      ) : null}
    </section>
  )
}
