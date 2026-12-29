// One ledger list shared by the sidebar and the chat page.
//
// The history panel lives in the shell sidebar, but the conversation it lists
// belongs to the chat page. Two independent reads would drift — after a send
// the sidebar would still show the list it loaded at startup — and clicking a
// row in one place would not move the other. So the shell owns the list, and
// the chat page asks it which session is open.

import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from 'react'
import { useLocation, useNavigate } from 'react-router-dom'
import {
  archiveSession,
  compactSession,
  deleteSession,
  forkSession,
  listProjects,
  listSessions,
  loadSession,
  pinSession,
  renameSession,
  sendTurn,
  setSessionProject,
  unbindProject as unbindProjectRequest,
  type ProjectSummary,
  type SessionSummary,
} from './client'
import { EMPTY_QUEUE, loadQueueMap, saveQueueMap, type QueuedTurn, type QueueMap } from './queue'
import { flushPendingModelSwitch } from './modelSwitchQueue'
import {
  isTauriHost,
  listenHost,
  RUN_STARTED_EVENT,
  TRAY_NEW_SESSION_EVENT,
  TRAY_OPEN_SETTINGS_EVENT,
} from '../host/tauri'
import { useI18n } from '../i18n/LanguageProvider'
import { useChatSample } from '../pages/chat/sampleData'

export interface ChatHistory {
  sessions: SessionSummary[]
  projects: ProjectSummary[]
  /** The session the chat page is showing; `null` means a new one. */
  activeId: string | null
  /**
   * The session currently generating a reply, or `null`. The chat page owns the
   * run; the sidebar shows a spinner on this row so a turn in flight is visible
   * from any route, not just while the chat page is on screen.
   */
  runningId: string | null
  setRunningId: (id: string | null) => void
  /**
   * The session with a running sub-agent or background worker, or `null`.
   *
   * Visual-only: it drives the same history-row spinner as `runningId`, but a
   * child or worker can outlive its parent turn, so it must not be mistaken for
   * a running turn by the queue drain (`runningId` still owns that decision).
   */
  activityId: string | null
  setActivityId: (id: string | null) => void
  /** True once the first read finished, so the panel can tell empty from loading. */
  ready: boolean
  error: string | null
  /**
   * One line about the last action: what it did, or why it could not.
   *
   * Every row action used to end in silence — a request that failed, a menu
   * that closed, nothing on screen. The panel now always has an answer to
   * "did that work?".
   */
  notice: string | null
  /** Whether the notice reports a success or a refusal. */
  noticeTone: 'ok' | 'error'
  dismissNotice: () => void
  /** Archived sessions are hidden unless the panel asks for them. */
  showArchived: boolean
  setShowArchived: (next: boolean) => void
  refresh: () => Promise<void>
  /** Record which session the chat page moved to (no navigation). */
  setActive: (id: string | null) => void
  /**
   * Ask for a blank conversation. A counter rather than `activeId === null`:
   * a null active id also happens for one render while a new session is being
   * created, and treating that as "start over" would wipe the turn in flight.
   */
  newSeq: number
  startNew: () => void
  /**
   * How many times the reader left one conversation for another — a new one or
   * an existing row.
   *
   * The chat page hangs per-conversation state off this: the browser pane is a
   * native view, not part of the DOM, so it cannot follow the reader into the
   * next conversation and has to be closed when they leave.
   */
  switchSeq: number
  /** Open a session: switch to the chat route and show it. */
  open: (id: string) => void
  rename: (id: string, title: string) => Promise<void>
  setPinned: (id: string, pinned: boolean) => Promise<void>
  setArchived: (id: string, archived: boolean) => Promise<void>
  remove: (id: string) => Promise<void>
  fork: (id: string) => Promise<string | null>
  compact: (id: string, keepLast: number) => Promise<void>
  /** Messages waiting behind a running turn, keyed by conversation id. */
  queues: QueueMap
  queueFor: (sessionId: string | null) => QueuedTurn[]
  enqueueQueued: (sessionId: string, item: QueuedTurn) => void
  dropQueued: (sessionId: string, id: string) => void
  moveQueued: (sessionId: string, from: string, to: string) => void
  /** A manual compaction is in flight for this conversation; its queue waits. */
  setCompacting: (sessionId: string, active: boolean) => void
  /** Move a conversation out of its project; the folder is left untouched. */
  detach: (id: string) => Promise<void>
  /** Remove a workspace binding; conversations detach, local files are untouched. */
  unbindProject: (path: string) => Promise<void>
}

const HistoryContext = createContext<ChatHistory | null>(null)

/** How many rows the panel shows; the ledger pages beyond this on demand. */
const HISTORY_LIMIT = 50

/**
 * A send sets the hint just before the host writes the ledger row to
 * `running`. The read issued right after the hint can therefore still see the
 * row idle; an idle answer only means the turn ended after this grace window.
 */
const RUNNING_HINT_GRACE_MS = 2500

/**
 * The session the page was last showing.
 *
 * The chat page is one route among many: leaving it unmounts the conversation,
 * and coming back used to start from a blank page even though nothing had
 * closed the conversation. Remembering the id makes the return land where the
 * reader left, including on a run that is still going.
 */
const ACTIVE_KEY = 'anvil.chat.session'

function readActive(): string | null {
  try {
    return window.localStorage.getItem(ACTIVE_KEY)
  } catch {
    return null
  }
}

function writeActive(id: string | null) {
  try {
    if (id) window.localStorage.setItem(ACTIVE_KEY, id)
    else window.localStorage.removeItem(ACTIVE_KEY)
  } catch {
    // A locked-down webview is not a reason to lose the session on screen.
  }
}

export function ChatHistoryProvider({ children }: { children: ReactNode }) {
  const navigate = useNavigate()
  const location = useLocation()
  const sample = useChatSample()
  const { t } = useI18n()
  const [sessions, setSessions] = useState<SessionSummary[]>([])
  const [projects, setProjects] = useState<ProjectSummary[]>([])
  const [activeId, setActiveId] = useState<string | null>(() => readActive())
  const [runningId, setRunningIdState] = useState<string | null>(null)
  const [activityId, setActivityId] = useState<string | null>(null)
  const [newSeq, setNewSeq] = useState(0)
  const [switchSeq, setSwitchSeq] = useState(0)
  const [ready, setReady] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [notice, setNotice] = useState<string | null>(null)
  const [noticeTone, setNoticeTone] = useState<'ok' | 'error'>('ok')
  const [showArchived, setShowArchived] = useState(false)
  const [queues, setQueues] = useState<QueueMap>(() => (sample ? {} : loadQueueMap()))
  const [queuePulse, setQueuePulse] = useState(0)
  const [compactingIds, setCompactingIds] = useState<string[]>([])
  const queuesRef = useRef(queues)
  queuesRef.current = queues
  const runningIdRef = useRef<string | null>(null)
  runningIdRef.current = runningId
  const compactingRef = useRef<Set<string>>(new Set())
  const dispatchingRef = useRef<Set<string>>(new Set())
  const mounted = useRef(true)
  const activeRef = useRef<string | null>(null)
  const runningHint = useRef<{ id: string; setAt: number; sawRunning: boolean } | null>(null)

  const setRunningId = useCallback((id: string | null) => {
    if (!id) {
      runningHint.current = null
      setRunningIdState(null)
      return
    }
    const hint = runningHint.current
    if (!hint || hint.id !== id) {
      runningHint.current = { id, setAt: Date.now(), sawRunning: false }
    }
    setRunningIdState(id)
  }, [])

  const updateQueues = useCallback((sessionId: string, update: (items: QueuedTurn[]) => QueuedTurn[]) => {
    setQueues((previous) => {
      const current = previous[sessionId] ?? EMPTY_QUEUE
      const next = update(current)
      const result = { ...previous }
      if (next.length === 0) delete result[sessionId]
      else result[sessionId] = next
      return result
    })
  }, [])

  const queueFor = useCallback(
    (sessionId: string | null) => (sessionId ? queues[sessionId] ?? EMPTY_QUEUE : EMPTY_QUEUE),
    [queues],
  )
  const enqueueQueued = useCallback(
    (sessionId: string, item: QueuedTurn) => updateQueues(sessionId, (items) => [...items, item]),
    [updateQueues],
  )
  const dropQueued = useCallback(
    (sessionId: string, id: string) => updateQueues(sessionId, (items) => items.filter((item) => item.id !== id)),
    [updateQueues],
  )
  const moveQueued = useCallback(
    (sessionId: string, from: string, to: string) => {
      updateQueues(sessionId, (items) => {
        const start = items.findIndex((item) => item.id === from)
        const target = items.findIndex((item) => item.id === to)
        if (start < 0 || target < 0 || start === target) return items
        const next = [...items]
        const [moved] = next.splice(start, 1)
        next.splice(target, 0, moved)
        return next
      })
    },
    [updateQueues],
  )
  const setCompacting = useCallback((sessionId: string, active: boolean) => {
    if (active) compactingRef.current.add(sessionId)
    else compactingRef.current.delete(sessionId)
    setCompactingIds(Array.from(compactingRef.current))
  }, [])

  useEffect(() => {
    mounted.current = true
    return () => {
      mounted.current = false
    }
  }, [])

  useEffect(() => {
    if (sample) return
    saveQueueMap(queues)
  }, [queues, sample])

  // A confirmation is an answer, not a banner: it goes away on its own.
  useEffect(() => {
    if (!notice) return
    const timer = window.setTimeout(() => setNotice(null), 6000)
    return () => window.clearTimeout(timer)
  }, [notice])

  const dismissNotice = useCallback(() => setNotice(null), [])

  const setActive = useCallback((id: string | null) => {
    activeRef.current = id
    setActiveId(id)
    writeActive(id)
  }, [])

  // Other pages open a conversation by writing the active id and navigating
  // here — the workbench's 继续对话 and global search both do this. This
  // provider lives in the shell and mounts once, so its `activeId` state was
  // read from localStorage before that write and would never see it: the chat
  // page then wrote its own current id back and the requested conversation was
  // lost. Adopt the stored id on every entry to /chat, before the page reads it.
  useEffect(() => {
    if (location.pathname !== '/chat') return
    const stored = readActive()
    if (stored !== activeRef.current) {
      activeRef.current = stored
      setActiveId(stored)
    }
  }, [location.pathname])

  const refresh = useCallback(async () => {
    if (!isTauriHost() || sample) {
      setReady(true)
      return
    }
    try {
      // `includeArchived` is what makes the archive action reversible: the rows
      // come back when the panel asks for them.
      const [page, index] = await Promise.all([
        listSessions({ limit: HISTORY_LIMIT, includeArchived: showArchived }),
        listProjects(),
      ])
      if (!mounted.current) return
      setSessions(page.sessions)
      setProjects(index)
      setError(null)
      // A session deleted elsewhere must not stay the active one. Only decide
      // that from a complete list: an old conversation beyond the first page is
      // missing from `sessions` without having been deleted, and dropping it
      // would blank the page the reader just came back to.
      const complete = page.sessions.length < HISTORY_LIMIT
      if (
        complete &&
        activeRef.current &&
        !page.sessions.some((row) => row.id === activeRef.current)
      ) {
        setActive(null)
      }
      // The ledger owns the end of a turn. Clear the hint once the row for it
      // is seen running and then idle, or once the grace window rules out a
      // read that landed before `session_send` wrote the running status.
      const hint = runningHint.current
      if (hint) {
        const row = page.sessions.find((session) => session.id === hint.id)
        if (row?.status === 'running') {
          hint.sawRunning = true
        } else if (row || complete) {
          if (hint.sawRunning || Date.now() - hint.setAt >= RUNNING_HINT_GRACE_MS) {
            runningHint.current = null
            setRunningIdState(null)
          }
        }
      }
    } catch (cause) {
      if (mounted.current) setError(cause instanceof Error ? cause.message : String(cause))
    } finally {
      if (mounted.current) setReady(true)
    }
  }, [sample, setActive, showArchived])

  useEffect(() => {
    void refresh()
  }, [refresh])

  // A turn in flight belongs to the ledger, not to the page that started it.
  // Keep refreshing while any session is `running` or a hint is waiting for the
  // ledger to catch up, from whichever route the reader is on, so a sidebar
  // spinner stays until the host ends the run and clears while the reader is
  // away. This used to live in ChatPage keyed on that page's `live.running`, so
  // switching away stopped the polling and left a spinner that never cleared.
  const anyRunning = sessions.some((session) => session.status === 'running')
  const hasHint = runningId !== null
  useEffect(() => {
    if (sample || !isTauriHost() || (!anyRunning && !hasHint)) return
    const timer = window.setInterval(() => void refresh(), 2000)
    return () => window.clearInterval(timer)
  }, [sample, anyRunning, hasHint, refresh])

  // Ask the ledger straight away when a hint appears; the grace window keeps a
  // premature idle read from dropping the spinner before `session_send` lands.
  useEffect(() => {
    if (sample || !isTauriHost() || !runningId) return
    void refresh()
  }, [sample, runningId, refresh])

  // Once the grace window closes, read once more so an idle row clears the hint
  // even though the regular poll's next tick is still ahead.
  useEffect(() => {
    if (sample || !isTauriHost() || !runningId) return
    const hint = runningHint.current
    if (!hint || hint.sawRunning) return
    const remaining = hint.setAt + RUNNING_HINT_GRACE_MS - Date.now()
    const timer = window.setTimeout(() => void refresh(), Math.max(0, remaining) + 20)
    return () => window.clearTimeout(timer)
  }, [sample, runningId, refresh])

  // Drain each conversation's queue only when that conversation is idle:
  // while its turn is running, while a compaction is rewriting its context, or
  // while another drained send for it is still in flight. This provider lives
  // in the shell, so leaving /chat for another page does not stop the drain.
  useEffect(() => {
    if (sample || !isTauriHost() || !ready) return
    const drainOne = async (sessionId: string, item: QueuedTurn) => {
      if (dispatchingRef.current.has(sessionId)) return
      if (runningId === sessionId) return
      if (compactingRef.current.has(sessionId)) return
      const row = sessions.find((entry) => entry.id === sessionId)
      if (row?.status === 'running') return
      dispatchingRef.current.add(sessionId)
      // The list is a snapshot that can lag the ledger. Before a queued send
      // starts a new turn, confirm against the session itself that the old turn
      // really finished — otherwise switching away mid-run would launch the
      // queue a moment early.
      try {
        const detail = await loadSession(sessionId)
        if (
          !mounted.current ||
          detail.session.status === 'running' ||
          compactingRef.current.has(sessionId) ||
          runningIdRef.current === sessionId
        ) {
          dispatchingRef.current.delete(sessionId)
          return
        }
      } catch {
        dispatchingRef.current.delete(sessionId)
        return
      }
      // A model pick made while the last turn ran is saved before this turn
      // starts, so the queued message runs on the model the reader chose.
      await flushPendingModelSwitch(sessionId)
      if (!mounted.current) {
        dispatchingRef.current.delete(sessionId)
        return
      }
      if (runningIdRef.current !== sessionId) setRunningId(sessionId)
      let failure: string | null = null
      let sending: Promise<{ status: string; error?: string | null }> | null = null
      try {
        // Take the head out as soon as the host accepts the turn, not when the
        // next minute-long generation finishes: otherwise reopening the
        // conversation during the new run shows the already-sent message as
        // still queued.
        sending = sendTurn(
          sessionId,
          item.text,
          item.refs ?? [],
          item.permission ?? 'medium',
          item.thinking,
        )
        updateQueues(sessionId, (items) => items.filter((entry) => entry.id !== item.id))
        const report = await sending
        if (report.status === 'failed' || report.status === 'aborted') {
          failure = report.error || report.status
        }
      } catch (cause) {
        failure = cause instanceof Error ? cause.message : String(cause)
      }
      if (failure && mounted.current) {
        setNoticeTone('error')
        setNotice(t('chat.queue.autoFailed', { message: failure }))
      }
      await refresh().catch(() => undefined)
      dispatchingRef.current.delete(sessionId)
      if (mounted.current) {
        if (runningIdRef.current === sessionId) setRunningId(null)
        // A queues update during the run was ignored while this session had a
        // drain in flight; pulse once more so the next item can go now.
        setQueuePulse((value) => value + 1)
      }
    }
    for (const [sessionId, items] of Object.entries(queuesRef.current)) {
      if (items.length === 0) continue
      void drainOne(sessionId, items[0])
    }
  }, [compactingIds, queuePulse, queues, ready, refresh, runningId, sample, sessions, setRunningId, t, updateQueues])

  const startNew = useCallback(() => {
    setActive(null)
    setNewSeq((current) => current + 1)
    setSwitchSeq((current) => current + 1)
  }, [setActive])

  const open = useCallback(
    (id: string) => {
      setActive(id)
      setSwitchSeq((current) => current + 1)
      navigate('/chat')
    },
    [navigate, setActive],
  )

  // Tray / menu-bar actions and host-originated runs. The host hides the
  // window instead of quitting, so tray events are the native controls' way
  // back into the page. `run-started` announces a turn the page did not send
  // (a scheduled fire, a DingTalk message, a worker report): the conversation
  // may be brand new, so refresh the shared ledger list to put it in the
  // sidebar without waiting for a manual reload or remount.
  useEffect(() => {
    // Sample data is self-contained: never touch the host bridge there, not
    // even to subscribe to events.
    if (!isTauriHost() || sample) return
    let disposed = false
    const stops: Array<() => void> = []
    const on = (event: string, handler: () => void) => {
      void listenHost(event, handler)
        .then((stop) => {
          if (disposed) stop()
          else stops.push(stop)
        })
        .catch(() => {
          // Hosts without an event bridge still work through the sidebar.
        })
    }
    on(TRAY_NEW_SESSION_EVENT, () => {
      if (sample) return
      startNew()
      navigate('/chat')
    })
    on(TRAY_OPEN_SETTINGS_EVENT, () => {
      if (sample) return
      navigate('/settings#general')
    })
    on(RUN_STARTED_EVENT, () => {
      if (sample) return
      void refresh()
    })
    return () => {
      disposed = true
      for (const stop of stops) stop()
    }
  }, [navigate, refresh, sample, startNew])

  /**
   * Run one row action and say what happened.
   *
   * Failures used to disappear: `finally` refreshed the list and the rejected
   * promise went nowhere, so a refused rename looked exactly like a menu that
   * did nothing. The list is refreshed either way, and the reason is put on
   * screen.
   */
  const run = useCallback(
    async <T,>(action: () => Promise<T>, done: string | ((value: T) => string)) => {
      try {
        const value = await action()
        if (mounted.current) {
          setNoticeTone('ok')
          setNotice(typeof done === 'function' ? done(value) : done)
        }
      } catch (cause) {
        const reason = cause instanceof Error ? cause.message : String(cause)
        if (mounted.current) {
          setNoticeTone('error')
          setNotice(t('chat.history.failed', { reason }))
        }
      } finally {
        await refresh()
      }
    },
    [refresh, t],
  )

  const rename = useCallback(
    (id: string, title: string) =>
      run(() => renameSession(id, title), t('chat.history.renamed')),
    [run, t],
  )

  const setPinned = useCallback(
    (id: string, pinned: boolean) =>
      run(() => pinSession(id, pinned), pinned ? t('chat.history.pinned') : t('chat.history.unpinned')),
    [run, t],
  )

  const setArchived = useCallback(
    (id: string, archived: boolean) =>
      run(
        async () => {
          await archiveSession(id, archived)
          if (archived && activeRef.current === id) setActive(null)
        },
        archived ? t('chat.history.archived') : t('chat.history.unarchived'),
      ),
    [run, setActive, t],
  )

  const remove = useCallback(
    (id: string) =>
      run(
        async () => {
          await deleteSession(id)
          updateQueues(id, () => [])
          if (activeRef.current === id) setActive(null)
        },
        t('chat.history.deleted'),
      ),
    [run, setActive, t],
  )

  const detach = useCallback(
    (id: string) =>
      run(() => setSessionProject(id, ''), t('chat.composer.project.detached')),
    [run, t],
  )

  const unbindProject = useCallback(
    async (path: string) => {
      await unbindProjectRequest(path)
      await refresh()
    },
    [refresh],
  )

  const fork = useCallback(
    async (id: string) => {
      let created: string | null = null
      await run(async () => {
        const branch = await forkSession(id)
        created = branch.id
        open(branch.id)
      }, t('chat.history.forked'))
      return created
    },
    [open, run, t],
  )

  const compact = useCallback(
    (id: string, keepLast: number) =>
      run(
        () => compactSession(id, keepLast),
        (report) =>
          report.skipped
            ? t('chat.compact.skipped')
            : t('chat.history.compacted', { folded: report.collapsed, kept: report.kept }),
      ),
    [run, t],
  )

  const value = useMemo<ChatHistory>(
    () => ({
      sessions,
      projects,
      activeId,
      runningId,
      setRunningId,
      activityId,
      setActivityId,
      newSeq,
      switchSeq,
      ready,
      error,
      notice,
      noticeTone,
      dismissNotice,
      showArchived,
      setShowArchived,
      refresh,
      setActive,
      startNew,
      open,
      rename,
      setPinned,
      setArchived,
      remove,
      fork,
      compact,
      detach,
      unbindProject,
      queues,
      queueFor,
      enqueueQueued,
      dropQueued,
      moveQueued,
      setCompacting,
    }),
    [
      sessions,
      projects,
      activeId,
      runningId,
      activityId,
      setActivityId,
      newSeq,
      switchSeq,
      ready,
      error,
      notice,
      noticeTone,
      dismissNotice,
      showArchived,
      setShowArchived,
      refresh,
      setActive,
      startNew,
      open,
      rename,
      setPinned,
      setArchived,
      remove,
      fork,
      compact,
      detach,
      unbindProject,
      queues,
      queueFor,
      enqueueQueued,
      dropQueued,
      moveQueued,
      setCompacting,
    ],
  )

  return <HistoryContext.Provider value={value}>{children}</HistoryContext.Provider>
}

/**
 * The shared history. Outside the provider (unit tests of one page) it degrades
 * to an empty, inert list instead of throwing: a missing sidebar must not take
 * the chat down.
 */
export function useChatHistory(): ChatHistory {
  const value = useContext(HistoryContext)
  if (value) return value
  return EMPTY_HISTORY
}

const EMPTY_HISTORY: ChatHistory = {
  sessions: [],
  projects: [],
  activeId: null,
  runningId: null,
  setRunningId: () => undefined,
  activityId: null,
  setActivityId: () => undefined,
  newSeq: 0,
  switchSeq: 0,
  ready: true,
  error: null,
  notice: null,
  noticeTone: 'ok',
  dismissNotice: () => undefined,
  showArchived: false,
  setShowArchived: () => undefined,
  refresh: async () => undefined,
  setActive: () => undefined,
  startNew: () => undefined,
  open: () => undefined,
  rename: async () => undefined,
  setPinned: async () => undefined,
  setArchived: async () => undefined,
  remove: async () => undefined,
  fork: async () => null,
  compact: async () => undefined,
  detach: async () => undefined,
  unbindProject: async () => undefined,
  queues: {},
  queueFor: () => EMPTY_QUEUE,
  enqueueQueued: () => undefined,
  dropQueued: () => undefined,
  moveQueued: () => undefined,
  setCompacting: () => undefined,
}
