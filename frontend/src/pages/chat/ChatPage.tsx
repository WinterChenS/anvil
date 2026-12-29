import {
  Fragment,
  createContext,
  memo,
  useCallback,
  useContext,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type FormEvent,
  type KeyboardEvent,
  type ReactNode,
} from 'react'
import { Link, useLocation, useNavigate } from 'react-router-dom'
import {
  buildTurnParts,
  printedNotices,
  useChatSession,
  withStoredAnswer,
  type AgentChoice,
  type LiveTool,
  type ModelChoice,
  type TurnFailure,
  type TurnPart,
} from '../../chat/useChatSession'
import { turnUsage, type TurnUsage } from '../../chat/usage'
import { formatTokenAmount } from '../../format/tokens'
import type { QueuedTurn } from '../../chat/queue'
import { registerPendingModelSwitch } from '../../chat/modelSwitchQueue'
import { useI18n } from '../../i18n/LanguageProvider'
import type { Language, MessageKey } from '../../i18n/catalogue'
import Icon from '../../shell/Icon'
import AgentAvatar from '../../shell/AgentAvatar'
import { ROUTES_BY_ID } from '../../shell/routes'
import { PREF_SHOW_TIMELINE, PREF_SHOW_USAGE, useBoolPreference, useSendShortcut } from '../../preferences/flags'
import { useCatalog } from '../../catalog/useCatalog'
import {
  installPiSubagent,
  piSubagentStatus,
  type CatalogSkill,
  type PiSubagentStatus,
} from '../../catalog/client'
import ChatDialogs, { type ChatDialogKind, type ExportRequest } from './ChatDialogs'
import { PathActionMenu } from './PathActionMenu'
import { SelectionMenu } from './SelectionMenu'
import { browserPaneMode, previewOpensInBrowser } from './browserPane'
import {
  AgentActivityButton,
  SubAgentDrawer,
  isRunningStatus,
  matchNativeRun,
  mergeSubAgents,
} from './SubAgents'
import { useNativeSubagents } from './useNativeSubagents'
import { THINKING_LABELS, clampThinkingLevel, supportedThinkingLevels } from '../../shell/thinking'
import { TEXT_CONTEXT_MENU_NOTICE_EVENT } from '../../shell/textContextMenuNotice'
import {
  describeSessionError,
  browserAction,
  browserScroll,
  browserClose,
  browserBounds,
  browserOpen,
  browserOpenFile,
  browserTabs as fetchBrowserTabs,
  browserTabNew,
  browserTabSelect,
  browserTabClose,
  loadSessionEvents,
  THINKING_LEVELS,
  type ApprovalDecision,
  type ApprovalRequest,
  type ContextEntry,
  type ContextRef,
  type PermissionMode,
  type PiImage,
  type RunStatus,
  type SessionEvent,
  type SessionMessage,
  type SessionSummary,
  setSessionModel,
  workerOverview,
  type BrowserTabInfo,
  type ThinkingLevel,
  type UiAnswer,
  type UiRequest,
} from '../../chat/client'
import { revealExportedPath } from '../../host/reveal'
import {
  BROWSER_SHOW_EVENT,
  BROWSER_TABS_EVENT,
  listenHost,
  type BrowserShowPayload,
  type BrowserTabsState,
  WORKERS_EVENT,
  type WorkersPayload,
  type WorkerInfo,
} from '../../host/tauri'
import {
  anchorOffsetFor,
  anchorPosition,
  bottomOffset,
  captureAnchor,
  isNearBottom,
  isOurScroll,
  scrollIntent,
  tailHeightFor,
  topOffsetFor,
  userPinKey,
  type ScrollAnchor,
} from './threadScroll'

/**
 * How quiet a reader's scrolling must be before layout compensation may write
 * `scrollTop`. Wheel, touch, keyboard and scroll events keep this window open,
 * so kinetic/momentum scrolling and the async scroll event of a gesture never
 * fight the anchor restore.
 */
const READING_SCROLL_QUIET_MS = 220
import { ExtensionUiCard } from './ExtensionUiCard'
import { useAutoGrow } from './useAutoGrow'
import { sanitizeComposerEdit, sanitizeComposerText } from './composerText'
import { EMPTY_ATTACHMENTS, useComposerDrafts, type Attachment } from './useComposerDrafts'
import ChatHistoryPanel from './ChatHistoryPanel'
import { imageSrc } from '../../chat/image'
import { useWorkspace } from '../../workspace/WorkspaceProvider'
import { copyText } from './copyText'
import { pickWorkspace, pickWorkspaceFiles } from '../../workspace/client'
import { useImageHoverPreview } from './useImageHover'
import { pasteSignature, pastedImageFiles, savePastedImages } from './paste'
import ChatRail, { type RailTab } from './ChatRail'
import { sampleChat, useChatSample, type ChatProse, type ChatTool, type SampleMessage } from './sampleData'
import { useChatHistory } from '../../chat/ChatHistoryProvider'
import { handoffDraft, takePendingHandoff, type MeetingHandoff } from '../../meetings/handoff'
import { Markdown } from './Markdown'
import { chatClock, chatStamp, formatElapsed } from './time'
import { ConversationMinimap, type MinimapTurn } from './ConversationMinimap'
import {
  ActivityPanel,
  ActivityRow,
  ActivityStep,
  ActivitySteps,
  TOOL_STATUS_ICON,
  activityIcon,
  describeActivity,
  stepAction,
  type IconName,
} from './ActivityRows'
import {
  countParts,
  projectActivity,
  runPhase,
  formatToolDuration,
  toolCategory,
  toolStatus,
  toolTarget,
  type ActivityPhase,
  type DisplayNode,
  type ProcessPart,
  type ToolCategory,
} from './turnActivity'
import { useActivityDisclosure, type DisclosureApi } from './useActivityDisclosure'
import {
  chipEditPosition,
  InlineDraft,
  insertSkill,
  skillAtCaret,
  skillRanges,
  withoutRange,
} from './composerText'
import {
  insertAttachmentTokens,
  nextAttachmentAlias,
  removeAttachmentToken,
} from './attachmentTokens'
import './chat.css'

/** One row of the `@` picker: a project file, an installed skill, or a
 *  command the page itself runs. */
type MentionHit = {
  id: string
  name: string
  kind: Attachment['kind'] | 'command'
  path: string
  detail: string
  bytes: number
}

/**
 * A slash command the composer can run without asking the model.
 *
 * These are the operations this page actually implements, in the same shape pi
 * exposes them (`/compact [instructions]`). Keeping the list here — next to the
 * code that executes it — means the palette can never offer a command that
 * does nothing.
 */
type SlashCommand = {
  name: string
  /** Argument hint appended after the name when it is inserted. */
  args?: string
  labelKey: MessageKey
  descKey: MessageKey
  /** Only offered while a turn is streaming. */
  whileRunning?: boolean
}

const SLASH_COMMANDS: SlashCommand[] = [
  {
    name: 'compact',
    args: '[说明]',
    labelKey: 'chat.cmd.compact',
    descKey: 'chat.cmd.compactDesc',
  },
  { name: 'new', labelKey: 'chat.cmd.new', descKey: 'chat.cmd.newDesc' },
  { name: 'stop', labelKey: 'chat.cmd.stop', descKey: 'chat.cmd.stopDesc', whileRunning: true },
  { name: 'export', labelKey: 'chat.cmd.export', descKey: 'chat.cmd.exportDesc' },
]

/**
 * What opened the context picker: `@` lists project files and skills, the "+"
 * drawer's Skill entry narrows `@` to skills only, and `/` is a skill palette
 * that never mixes in files.
 */
type MentionMode = 'all' | 'skill' | 'slash'

/** What the composer may do when a runtime is actually connected. */
interface LiveComposer {
  models: ModelChoice[]
  model: ModelChoice | null
  /** Saved runtime+model bindings; the first entry is the derived default. */
  agents: AgentChoice[]
  onModel: (choice: ModelChoice) => void
  onSend: (text: string, context: ContextRef[]) => void
  /** Queue a message for the turn that is already running. */
  onQueue: (text: string, context: ContextRef[]) => void
  onStop: () => void
  /** Re-scan the machine for models. */
  onSync: () => void
  syncing: boolean
  running: boolean
  /** A manual context compaction is in flight; messages queue behind it. */
  compacting: boolean
}

export type { QueuedTurn } from '../../chat/queue'

/** How many trailing messages a compaction leaves verbatim. */
// The last exchange and the answer in progress; everything older is folded.
const COMPACT_KEEP_LAST = 2

/** Persisted trust level for the composer's permission picker. */
const PERMISSION_KEY = 'anvil.chat.permission'

/** Persisted thinking level for the composer's picker. */
const THINKING_KEY = 'anvil.chat.thinking'

/** The level stored last time, if it is still one pi accepts. */
function storedThinking(): ThinkingLevel {
  try {
    const saved = window.localStorage.getItem(THINKING_KEY)
    if (saved && (THINKING_LEVELS as readonly string[]).includes(saved)) {
      return saved as ThinkingLevel
    }
  } catch {
    // A locked-down webview must not break the page over a preference.
  }
  return 'medium'
}

/** `runtime::model` is unique even when two runtimes publish the same id. */
function modelKey(choice: ModelChoice): string {
  return `${choice.runtimeId}::${choice.modelId}`
}

/** The catalog's declared window for a model; 0 means nobody declared one. */
function declaredWindow(choice: ModelChoice | null | undefined): number {
  const window = choice?.contextWindow
  return typeof window === 'number' && Number.isFinite(window) && window > 0 ? window : 0
}

/** A byte count as the reader thinks of it. */
function prettySize(bytes: number): string {
  if (bytes >= 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`
  if (bytes >= 1024) return `${Math.round(bytes / 1024)} KB`
  return `${bytes} B`
}

const RAIL_WIDTH_KEY = 'anvil.chat.railWidth'
/** A remembered pane can be as wide as a large monitor allows. */
const MAX_REMEMBERED_RAIL_WIDTH = 4000

/** The pane remembers its width; it is a preference, not session state. */
function readRailWidth(): number {
  try {
    const raw = window.localStorage.getItem(RAIL_WIDTH_KEY)
    const value = raw ? Number(raw) : Number.NaN
    if (Number.isFinite(value) && value >= 300 && value <= MAX_REMEMBERED_RAIL_WIDTH) return value
  } catch {
    /* a browser without storage is fine */
  }
  return 400
}

function writeRailWidth(width: number) {
  try {
    window.localStorage.setItem(RAIL_WIDTH_KEY, String(Math.round(width)))
  } catch {
    /* the width simply will not be remembered */
  }
}

/** Stable anchor for one user+assistant round: the run, or the message. */
function turnId(message: { id: string; runId?: string }): string {
  return `turn-${message.runId ?? message.id}`
}

function useNarrow() {
  const [narrow, setNarrow] = useState(() => {
    if (typeof window.matchMedia !== 'function') return false
    return window.matchMedia('(max-width: 900px)').matches
  })
  useEffect(() => {
    if (typeof window.matchMedia !== 'function') return
    const query = window.matchMedia('(max-width: 900px)')
    const update = () => setNarrow(query.matches)
    update()
    query.addEventListener?.('change', update)
    return () => query.removeEventListener?.('change', update)
  }, [])
  return narrow
}

/** Split a ledger by run, keeping ledger order inside each run. */
function groupByRun(events: SessionEvent[]): Record<string, SessionEvent[]> {
  const grouped: Record<string, SessionEvent[]> = {}
  for (const event of events) (grouped[event.runId] ??= []).push(event)
  return grouped
}

/** Slice a ledger into per-run parts, keeping ledger order inside each run. */
function partsByRun(events: SessionEvent[], shown: Set<string> = new Set()): Record<string, TurnPart[]> {
  // One pass to group, one short build per run: the ledger interleaves runs,
  // and re-scanning all of it for every run turned a settled session with many
  // turns into an O(runs x events) walk on each reload.
  //
  // `shown` is carried across the runs on purpose: a notice the runtime repeats
  // every turn prints once, in the turn that first carried it.
  const result: Record<string, TurnPart[]> = {}
  for (const [run, runEvents] of Object.entries(groupByRun(events))) {
    result[run] = buildTurnParts(runEvents, run, shown)
  }
  return result
}

/**
 * Reasoning, tool calls and their results belong to the reply they produced.
 *
 * The completed ledger is read once when a turn settles, so every earlier
 * answer keeps its own ordered blocks and its own token count; while a turn
 * streams, the same shape is built from the live poll. Building both from
 * `buildTurnParts` is what keeps the transcript from re-arranging itself when
 * the answer lands, and it is why a second reasoning burst after a tool call
 * shows up as its own block instead of being folded into the first one.
 */
const EMPTY_SESSION_EVENTS: SessionEvent[] = []
const EMPTY_MESSAGES: SessionMessage[] = []
const EMPTY_RUN_IDS: Set<string> = new Set()
const EMPTY_SKILLS: CatalogSkill[] = []
const NOOP = () => undefined

function sameMapEntries<T>(left: Record<string, T>, right: Record<string, T>): boolean {
  const leftKeys = Object.keys(left)
  const rightKeys = Object.keys(right)
  if (leftKeys.length !== rightKeys.length) return false
  for (const key of leftKeys) {
    if (left[key] !== right[key]) return false
  }
  return true
}

function usageByRun(events: SessionEvent[]): Record<string, TurnUsage> {
  const result: Record<string, TurnUsage> = {}
  for (const [run, runEvents] of Object.entries(groupByRun(events))) {
    const total = turnUsage(runEvents)
    if (total) result[run] = total
  }
  return result
}

function stopReasonsByRun(events: SessionEvent[]): Record<string, string> {
  const result: Record<string, string> = {}
  for (const event of events) {
    if (event.kind !== 'message_completed') continue
    const reason = event.payload.stopReason
    if (typeof reason === 'string' && reason !== '') result[event.runId] = reason
  }
  return result
}

interface ActiveAutoRetry {
  attempt: number | null
  maxAttempts: number | null
  message: string
}

/**
 * The provider retry the live turn is still waiting on, if any.
 *
 * Pi clears an abandoned attempt's streamed text when it starts retrying; the
 * notice explains that disappearance until the retry answers or ends.
 */
function activeAutoRetry(events: SessionEvent[]): ActiveAutoRetry | null {
  let active: ActiveAutoRetry | null = null
  const ordered = [...events].sort((left, right) => left.seq - right.seq)
  for (const event of ordered) {
    if (event.kind === 'unknown' && event.payload.type === 'auto_retry') {
      const phase = typeof event.payload.phase === 'string' ? event.payload.phase : 'start'
      if (phase === 'end') {
        active = null
        continue
      }
      active = {
        attempt: typeof event.payload.attempt === 'number' ? event.payload.attempt : null,
        maxAttempts:
          typeof event.payload.maxAttempts === 'number' ? event.payload.maxAttempts : null,
        message: typeof event.payload.message === 'string' ? event.payload.message.trim() : '',
      }
      continue
    }
    if (!active) continue
    if (event.kind === 'text_delta') {
      const delta = event.payload.delta
      if (typeof delta === 'string' && delta !== '') active = null
      continue
    }
    if (event.kind === 'message_completed' && event.payload.stopReason !== 'error') {
      const text =
        typeof event.payload.finalText === 'string'
          ? event.payload.finalText
          : typeof event.payload.text === 'string'
            ? event.payload.text
            : ''
      if (text.trim() !== '') active = null
    }
  }
  return active
}

function useRunDetail(
  sessionId: string | undefined,
  running: boolean,
  turnEvents: SessionEvent[],
): {
  parts: Record<string, TurnPart[]>
  /** Ledger-only parts, stable while only the live poll changes. */
  storedParts: Record<string, TurnPart[]>
  /** Live-poll parts for the in-flight run(s), rebuilt only with the poll. */
  liveRunParts: Record<string, TurnPart[]>
  usage: Record<string, TurnUsage>
  shownNotices: Set<string>
  /** How each run's last assistant message ended: `stop`, `length`, `error`… */
  stopReasons: Record<string, string>
} {
  // The ledger is owned by one session at a time. Keeping the old session's
  // rows visible while the next read is in flight briefly inserted activity
  // rows under unrelated messages, changing the column height and pushing the
  // reader somewhere else. Only a ledger tagged with the current id counts.
  const [ledgerState, setLedgerState] = useState<{
    sessionId: string | undefined
    events: SessionEvent[]
  }>(() => ({ sessionId: undefined, events: EMPTY_SESSION_EVENTS }))
  useEffect(() => {
    // Read the ledger even while a turn is running. Skipping it meant that
    // coming back to a session mid-turn showed only the turn in flight: the
    // earlier answers lost the reasoning and tool cards they had while the page
    // was open, because nothing was loaded until the run ended.
    if (!sessionId) {
      setLedgerState({ sessionId: undefined, events: EMPTY_SESSION_EVENTS })
      return
    }
    let cancelled = false
    setLedgerState((previous) =>
      previous.sessionId === sessionId
        ? previous
        : { sessionId, events: EMPTY_SESSION_EVENTS },
    )
    void loadSessionEvents(sessionId, 0)
      .then((events) => {
        if (!cancelled) setLedgerState({ sessionId, events })
      })
      .catch(() => undefined)
    return () => {
      cancelled = true
    }
  }, [sessionId, running])
  const ledger =
    ledgerState.sessionId === sessionId ? ledgerState.events : EMPTY_SESSION_EVENTS

  // ---- historical (ledger) derivations -----------------------------------
  // Only the ledger changes these. A streaming poll appending one event must
  // not walk a thousand-row ledger again.
  const storedParts = useMemo(() => partsByRun(ledger), [ledger])
  const storedUsage = useMemo(() => usageByRun(ledger), [ledger])
  const storedStopReasons = useMemo(() => stopReasonsByRun(ledger), [ledger])
  // The in-flight run is identified by the first live row. Its id is stable
  // while tokens stream, so the notice scan above is not repeated every tick.
  const inFlightRunId = useMemo(() => turnEvents[0]?.runId ?? '', [turnEvents])
  // What the turns above have already shown. The run in flight is left out on
  // purpose: its own notice must print while it streams, not only once it
  // settles. Skipping it here also keeps the live turn from printing a line the
  // settled transcript already carries.
  const shownNotices = useMemo(() => {
    return printedNotices(
      inFlightRunId ? ledger.filter((event) => event.runId !== inFlightRunId) : ledger,
    )
  }, [ledger, inFlightRunId])

  // ---- live (poll) derivations -------------------------------------------
  const liveRunParts = useMemo(
    () => partsByRun(turnEvents, new Set(shownNotices)),
    [turnEvents, shownNotices],
  )
  const liveUsage = useMemo(() => usageByRun(turnEvents), [turnEvents])
  const liveStopReasons = useMemo(() => stopReasonsByRun(turnEvents), [turnEvents])

  // Merge without cloning historical run arrays: memoized transcript rows
  // compare their `parts` prop by reference.
  const parts = useMemo(() => {
    if (Object.keys(liveRunParts).length === 0) return storedParts
    const merged: Record<string, TurnPart[]> = { ...storedParts }
    for (const [run, runParts] of Object.entries(liveRunParts)) {
      // A live prefix must never replace a fuller ledger snapshot. Ties go to
      // the live copy, which carries the tool results the reload may not have
      // stored yet.
      if (runParts.length >= (merged[run]?.length ?? 0)) merged[run] = runParts
    }
    return merged
  }, [storedParts, liveRunParts])

  // Per-turn tokens. The ledger is authoritative once the turn is written; the
  // run in flight is summed from the events polled so far, so the number grows
  // while the runtime works instead of appearing only at the end.
  const usage = useMemo(() => {
    if (Object.keys(liveUsage).length === 0) return storedUsage
    return { ...storedUsage, ...liveUsage }
  }, [storedUsage, liveUsage])

  // Why each run's last message ended. `length` is the one worth telling the
  // reader about: the model's output was cut off, so an answer may be missing
  // or half-written, and nothing else in the transcript says so.
  const stopReasons = useMemo(() => {
    if (Object.keys(liveStopReasons).length === 0) return storedStopReasons
    return { ...storedStopReasons, ...liveStopReasons }
  }, [storedStopReasons, liveStopReasons])

  return { parts, storedParts, liveRunParts, usage, shownNotices, stopReasons }
}

/**
 * The copy affordance for a whole bubble. It lives in the message body, not in
 * a toolbar: the reader's eye is already there, and a code block keeps its own
 * button inside the block so the two are never confused. CSS keeps it hidden
 * until the body is hovered or focused; keyboard focus still reveals it.
 */
function CopyButton({ text, role }: { text: string; role: 'user' | 'agent' }) {
  const { t } = useI18n()
  const [copied, setCopied] = useState(false)
  const timer = useRef<number | null>(null)
  useEffect(
    () => () => {
      if (timer.current !== null) window.clearTimeout(timer.current)
    },
    [],
  )
  return (
    <button
      type="button"
      className="chat-copy-btn"
      data-testid="chat-message-copy"
      data-role={role}
      aria-label={copied ? t('chat.markdown.copied') : t('chat.message.copy')}
      title={copied ? t('chat.markdown.copied') : t('chat.message.copy')}
      onClick={() => {
        void copyText(text).then((ok) => {
          if (!ok) return
          setCopied(true)
          if (timer.current !== null) window.clearTimeout(timer.current)
          timer.current = window.setTimeout(() => setCopied(false), 1600)
        })
      }}
    >
      <Icon name={copied ? 'check' : 'copy'} size={13} />
    </button>
  )
}

/**
 * The rolling tail of the model's reasoning while a turn is still thinking.
 *
 * A line-scrolling window, not a disclosure: the writer gets to watch the
 * reasoning arrive and follow its tail without clicking anything. Once the
 * thinking burst ends the ticker disappears; the transcript never keeps a
 * static copy of it.
 */
export function ThinkingTicker({ text }: { text: string }) {
  const { t } = useI18n()
  const bodyRef = useRef<HTMLDivElement>(null)
  useEffect(() => {
    const body = bodyRef.current
    if (body) body.scrollTop = body.scrollHeight
  }, [text])
  if (!text.trim()) return null
  return (
    <section
      className="chat-live-thinking is-live"
      data-testid="chat-live-thinking"
      data-state="live"
      aria-live="polite"
    >
      <div className="chat-live-thinking-head">
        <Icon name="sparkle" size={11} />
        <span>{t('chat.live.thinkingLive', { count: text.length })}</span>
        <i className="chat-live-dot" aria-hidden="true" />
      </div>
      <div className="chat-live-thinking-body" ref={bodyRef} data-testid="chat-live-thinking-lines">
        {text}
      </div>
    </section>
  )
}

/**
 * What the runtime did, in the order it did it.
 *
 * One disclosure per reasoning burst, a card per tool call — so a run that
 * reasons, calls a tool and reasons again reads as exactly that, instead of all
 * its thinking being poured into a single box above the answer.
 */

/**
 * One turn's tokens, as the runtime counted them.
 *
 * `input` includes cached prompt reads (each model call in the turn re-sends the
 * conversation), so the cached part is called out separately instead of being
 * hidden inside a number that looks too large for one question.
 */
function UsageLine({ usage }: { usage: TurnUsage }) {
  const { t, language } = useI18n()
  const input = formatTokenAmount(usage.input, language)
  const output = formatTokenAmount(usage.output, language)
  return (
    <span data-testid="chat-usage">
      {usage.cached > 0
        ? t('chat.usage.cached', { input, output, cached: formatTokenAmount(usage.cached, language) })
        : t('chat.usage.line', { input, output })}
    </span>
  )
}

/** Each category keeps one shape in a list of steps. */
const STEP_ICON: Readonly<Record<ToolCategory, IconName>> = {
  command: 'terminal',
  read: 'file',
  search: 'search',
  edit: 'pen',
  other: 'terminal',
}

/**
 * Whether the reader's current selection starts inside a turn's process rows.
 *
 * A settling turn replaces the rows that were being selected. Anything that
 * moves focus or the scroll offset there collapses the selection and shifts
 * the words under the pointer, so the transcript leaves both alone until the
 * reader clicks again.
 */
export function selectionInActivity(scope: Node): boolean {
  const selection = typeof window.getSelection === 'function' ? window.getSelection() : null
  if (!selection || selection.isCollapsed || selection.rangeCount === 0) return false
  const anchor = selection.anchorNode
  if (!anchor) return false
  const element = anchor instanceof Element ? anchor : anchor.parentElement
  // A process row, not the answer: the words of the reply are not going to be
  // replaced, and a selection there survives focus moving.
  const row = element?.closest('[data-activity-key]')
  return Boolean(row && scope.contains(row))
}

/**
 * Hand focus back to the row a reader was reading when a live turn was replaced
 * by its settled form.
 *
 * The two forms are different components, so the node that held focus is gone
 * and the browser drops focus on the body: a keyboard reader then restarts from
 * the top of the page. `key` is the `part.key` of the row that had focus; if
 * that row is no longer on screen — the summary it now belongs to is closed —
 * focus lands on the turn's first row instead, which is where the same calls
 * are reachable in one click.
 *
 * Nothing is taken back if the reader moved focus somewhere themselves, or if
 * they are holding a selection: those are choices, not losses.
 */
export function restoreActivityFocus(
  scope: HTMLElement,
  run: string,
  key: string,
  /** The row that had focus was a step, not the group around it. */
  step = false,
): boolean {
  if (selectionInActivity(scope)) return false
  const active = document.activeElement
  if (active && active !== document.body && active.isConnected) return false
  const rows = [...scope.querySelectorAll<HTMLElement>('[data-activity-key]')].filter(
    (row) => row.closest('[data-run]')?.getAttribute('data-run') === run,
  )
  // A group's key is its first member's, so both rows can carry the same key.
  // The reader was on one of them; go back to that one.
  const same = rows.filter((row) => row.dataset.activityKey === key)
  const target =
    (step ? same.find((row) => row.classList.contains('chat-activity-step')) : same[0]) ??
    same[0] ??
    rows[0]
  const head = target?.querySelector<HTMLElement>('button')
  if (!head) return false
  // `preventScroll`: handing focus back must not also move the column.
  head.focus({ preventScroll: true })
  return true
}

/**
 * One turn's parts, in order.
 *
 * `unverified` — the default whenever the caller cannot vouch for the turn —
 * draws the original rows: a reasoning disclosure and a card per call. Every
 * phase the ledger can vouch for draws the compact rows instead: adjacent
 * ordinary calls share one row that opens into their list, a single call opens
 * straight into its detail, and reasoning is a row of its own. A live turn
 * keeps that row at its tail open while it streams; a settled one folds the
 * whole segment into one summary of what ran.
 *
 * The rows render the same parts; nothing here reorders, copies or drops one,
 * so folding a row cannot change what the turn contains.
 */
export const TurnPartsList = memo(function TurnPartsList({
  parts,
  live = false,
  phase,
  disclosure,
  sources = 0,
  onCite,
  onAnswerUi,
  onOpenPath,
  onPathError,
}: {
  parts: TurnPart[]
  live?: boolean
  /** The turn's state, as the caller established it. Defaults from `live`. */
  phase?: ActivityPhase
  /** The reader's disclosure state; a list rendered on its own keeps its own. */
  disclosure?: DisclosureApi
  sources?: number
  onCite?: () => void
  onAnswerUi?: (request: UiRequest, answer: UiAnswer) => void
  /** A file path in the answer was clicked; the page owns the preview pane. */
  onOpenPath?: (path: string) => void
  /** One of that path's menu actions was refused; the page shows the notice. */
  onPathError?: (message: string) => void
}) {
  const { t, language } = useI18n()
  // Declared before the empty guard so the hook order never depends on the
  // number of parts a turn happens to have.
  const ownDisclosure = useActivityDisclosure('turn')
  const gate = disclosure ?? ownDisclosure
  if (parts.length === 0) return null
  // Reasoning stays in the transcript as a collapsed row, both while it
  // streams and after the turn settles. While the last burst is live, a
  // line-scrolling ticker sits above that collapsed row; it disappears when the
  // burst ends, leaving the row to open on demand. Earlier bursts are rows too.
  const activeThinking =
    live && parts[parts.length - 1].kind === 'thinking'
      ? (parts[parts.length - 1] as Extract<TurnPart, { kind: 'thinking' }>)
      : null
  const visible = parts
  const bodyParts = activeThinking
    ? visible.filter((part) => part !== activeThinking)
    : visible
  if (visible.length === 0) return null
  const last = visible[visible.length - 1]
  const activity: ActivityPhase = phase ?? (live ? 'live' : 'unverified')
  // `null` is the untouched path below; the four others all fold.
  const folded: 'live' | 'completed' | 'aborted' | 'failed' | null =
    activity === 'unverified' ? null : activity
  /**
   * A burst of reasoning inside a settled group.
   *
   * It is a step like any other, so the summary's list reads in the order the
   * turn happened; it has no result state, only its own size.
   */
  const renderThinkingStep = (part: Extract<TurnPart, { kind: 'thinking' }>): ReactNode => (
    <ActivityRow
      key={part.key}
      testId="chat-activity-thinking"
      activityKey={part.key}
      icon="sparkle"
      label={t('chat.activity.thinking')}
      note={t('chat.activity.charCount', { count: part.text.length })}
      open={gate.stepOpen(part.key)}
      onToggle={() => gate.toggleStep(part.key)}
    >
      <div className="chat-activity-thinking">{part.text}</div>
    </ActivityRow>
  )

  const renderOriginal = (part: TurnPart): ReactNode => {
    if (part.kind === 'thinking') {
      return renderThinkingStep(part)
    }
    if (part.kind === 'tool') {
      // `live` means the turn is still running: a call without a result is
      // waiting there, and unknown everywhere else.
      return <LiveToolCard key={part.key} tool={part.tool} settled={!live} />
    }
    if (part.kind === 'agent') {
      // Nothing in the transcript. A delegation is the parent's own work,
      // but the child's words are not the parent's answer: printing even
      // one row here made a reply read as if it had stopped mid-sentence
      // and started again. The composer's control and its panel carry the
      // whole story.
      return null
    }
    if (part.kind === 'compaction') {
      // The runtime compacted its own context mid-turn. The row says so
      // where it happened: the answer below it was produced from a smaller
      // context than the transcript above it.
      const label =
        part.state === 'running'
          ? t('chat.compact.autoRunning')
          : part.state === 'failed'
            ? t('chat.compact.autoFailed')
            : part.reason === 'overflow'
              ? t('chat.compact.autoOverflow')
              : t('chat.compact.autoDone')
      const detail =
        part.state === 'running'
          ? t('chat.compact.autoRunningDetail')
          : part.state === 'failed'
            ? part.error || undefined
            : part.tokensBefore !== null && part.tokensAfter !== null
              ? t('chat.compact.autoDoneDetail', {
                  before: formatTokenAmount(part.tokensBefore, language),
                  after: formatTokenAmount(part.tokensAfter, language),
                })
              : undefined
      return (
        <CompactDivider
          key={part.key}
          state={part.state}
          label={label}
          detail={detail}
          testId="chat-compact-auto"
        />
      )
    }
    if (part.kind === 'steer') {
      // A steer stays inside the agent's message, right under its header:
      // the avatar is the paragraph break. While this is the last thing in
      // a running turn the agent has not acted on it yet, so the border
      // marches; once work follows, it settles into a solid line.
      const waiting = live && part === last
      return (
        <div
          className="chat-steer-note"
          key={part.key}
          data-state={waiting ? 'waiting' : 'accepted'}
          data-testid="chat-steer-note"
        >
          <span>{t('chat.subagent.steerLabel')}</span>
          <p>{part.text}</p>
          {part.context && part.context.length > 0 ? (
            <ContextChips meta={{ context: part.context }} />
          ) : null}
        </div>
      )
    }
    if (part.kind === 'extension_ui') {
      // The runtime is blocked on this answer; the card is how it gets one.
      return (
        <ExtensionUiCard
          key={part.key}
          request={part.request}
          answer={part.answer}
          onAnswer={onAnswerUi}
        />
      )
    }
    // The answer is a part like any other: when the runtime reasons or runs
    // a tool again, that text stays where it was written instead of being
    // hoisted into one block at the end of the turn.
    return (
      <div className="chat-prose chat-live-text chat-markdown" key={part.key} data-testid="chat-live-text">
        <Markdown
          text={part.text}
          sources={sources}
          onCite={onCite ?? NOOP}
          onOpenPath={onOpenPath}
          onPathError={onPathError}
        />
        {live && part === last ? <span className="chat-caret" aria-hidden="true" /> : null}
      </div>
    )
  }

  const activeThinkingRow = activeThinking ? (
    <Fragment key={`think-wrap-${activeThinking.key}`}>
      <ThinkingTicker text={activeThinking.text} />
      {renderThinkingStep(activeThinking)}
    </Fragment>
  ) : null

  if (folded === null) {
    return (
      <div className="chat-parts" data-testid="chat-turn-parts">
        {bodyParts.map(renderOriginal)}
        {activeThinkingRow}
      </div>
    )
  }

  // A folded phase's rows carry these ids: the live ones keep the names the
  // streaming transcript has always used, a settled turn gets its own so a
  // suite can tell the two apart.
  const isLive = folded === 'live'

  /**
   * What a call's row calls it: what it acted on, or the tool's own name when
   * the arguments offer nothing readable. The step row and the standalone card
   * share it, so one call does not read two ways in the same turn.
   */
  const callTitle = (tool: LiveTool): string => toolTarget(tool) || tool.name

  /** One call inside a group, or on its own when it is the whole group. */
  const renderStep = (part: Extract<TurnPart, { kind: 'tool' }>, standalone = false): ReactNode => {
    const category = toolCategory(part.tool.name)
    const status = toolStatus(part.tool, folded)
    return (
      <ActivityStep
        key={part.key}
        testId={isLive ? 'chat-live-tool' : 'chat-activity-tool'}
        activityKey={part.key}
        icon={STEP_ICON[category]}
        action={stepAction(category, t)}
        // A tool with no readable argument still says what it is.
        target={callTitle(part.tool)}
        status={status}
        durationMs={part.tool.durationMs}
        open={gate.stepOpen(part.key)}
        onToggle={() => gate.toggleStep(part.key)}
        standalone={standalone}
      >
        <ToolDetail tool={part.tool} />
      </ActivityStep>
    )
  }

  const renderMember = (member: ProcessPart, standalone = false): ReactNode =>
    member.kind === 'tool' ? renderStep(member, standalone) : renderThinkingStep(member)

  /** One folded group: a line while closed, its ordered steps while open. */
  const renderGroup = (node: Extract<DisplayNode, { kind: 'batch' | 'summary' }>): ReactNode => {
    // A settled group also speaks for the failed call that ended it, so the
    // line cannot say "ran 2 commands" over a card that says the third one
    // failed. That call is still drawn as its own row, not as a step here.
    const peeled = node.kind === 'summary' ? node.peeled : undefined
    const counted = peeled?.length ? [...node.members, ...peeled] : node.members
    const counts = countParts(counted, folded)
    const label = describeActivity(counts, folded, t, language)
    const icon = activityIcon(counts)
    if (node.members.length === 1) {
      // One call needs nothing between the reader and its output, and neither
      // does a lone burst of reasoning: one level, no list of one item.
      return renderMember(node.members[0], true)
    }
    const memberKeys = node.members.map((member) => member.key)
    // A group that was a single call a moment ago keeps the state the reader
    // gave that call, and a settled summary inherits the state of the live
    // batch it replaces: the key changes when reasoning joins the group, the
    // members do not.
    const fallback = memberKeys.some((key) => gate.stepOpen(key))
    const open = gate.nodeOpen(node.key, memberKeys, fallback)
    const toggle = () => gate.toggleNode(node.key, memberKeys, fallback)
    const testId = isLive ? 'chat-activity-group' : 'chat-activity-summary'
    if (!open) {
      return (
        <ActivityRow
          key={node.key}
          testId={testId}
          activityKey={node.key}
          icon={icon}
          label={label}
          // A settled row has no pulse: the turn is over, and a moving dot
          // would say work is still arriving.
          live={isLive && counts.pending > 0}
          open={false}
          onToggle={toggle}
        />
      )
    }
    return (
      <ActivityPanel
        key={node.key}
        testId={testId}
        activityKey={node.key}
        icon={icon}
        label={label}
        open
        onToggle={toggle}
      >
        <ActivitySteps>
          {node.members.map((member) => renderMember(member))}
        </ActivitySteps>
      </ActivityPanel>
    )
  }

  const renderNode = (node: DisplayNode): ReactNode => {
    if (node.kind !== 'original') return renderGroup(node)
    // A call that had to stay outside a group — failed, unresolved or holding
    // pictures — keeps its own card, titled by the same short target.
    if (node.part.kind === 'tool') {
      return (
        <LiveToolCard
          key={node.part.key}
          tool={node.part.tool}
          settled={!isLive}
          target={callTitle(node.part.tool)}
        />
      )
    }
    return renderOriginal(node.part)
  }

  // Thinking is a visible collapsed row of its own, so project each stretch of
  // tool calls separately and keep the reasoning between them in order.
  const foldedNodes: ReactNode[] = []
  let toolRun: TurnPart[] = []
  const flushTools = () => {
    if (toolRun.length === 0) return
    for (const node of projectActivity(toolRun, folded)) foldedNodes.push(renderNode(node))
    toolRun = []
  }
  for (const part of bodyParts) {
    if (part.kind === 'thinking') {
      flushTools()
      foldedNodes.push(renderOriginal(part))
    } else {
      toolRun.push(part)
    }
  }
  flushTools()

  return (
    <div className="chat-parts" data-testid="chat-turn-parts">
      {foldedNodes}
      {activeThinkingRow}
    </div>
  )
})

export function applyArchiveCompletedSubAgents(options: {
  archived: string[]
  ids: string[]
  activeId: string | null
  conversationId: string | null
  notify: (message: string) => void
  message: string
}): { archived: string[]; activeId: string | null } {
  const next = [...options.archived]
  for (const id of options.ids) {
    if (!next.includes(id)) next.push(id)
  }
  try {
    if (options.conversationId) {
      window.localStorage.setItem(
        `anvil.chat.subagents.archived.${options.conversationId}`,
        JSON.stringify(next),
      )
    }
  } catch {
    // A locked-down webview keeps the row; nothing else breaks.
  }
  options.notify(options.message)
  return {
    archived: next,
    activeId:
      options.activeId && options.ids.includes(options.activeId) ? null : options.activeId,
  }
}

export default function ChatPage() {
  const { t, language } = useI18n()
  const sample = useChatSample()
  const location = useLocation()
  const navigate = useNavigate()
  /**
   * A transcript handed over from a meeting page, waiting for the composer.
   *
   * The pending value is collected once — reading it clears the store — then
   * held here only until the composer has taken it, so nothing inserts twice.
   */
  const [handoff, setHandoff] = useState<MeetingHandoff | null>(null)
  const handoffSeen = useRef(false)

  // Off by default: a plain question/answer turn has no execution steps worth
  // a card. Settings → General can turn it back on for tool-heavy runs.
  const [showTimeline] = useBoolPreference(PREF_SHOW_TIMELINE, false)
  // Token counts are useful, but not everyone wants a number under every reply.
  const [showUsage] = useBoolPreference(PREF_SHOW_USAGE, true)
  // The agent the composer picked. Declared before the hook so the hook can
  // pass it to `session_open` and the host can apply the saved persona.
  const [pickedAgent, setPickedAgent] = useState(() =>
    new URLSearchParams(window.location.search).get('agent') ?? '',
  )
  // The directory the next conversation runs in. A new session is created on
  // the first send, so the workspace is read then (through a ref) rather than
  // being frozen when the page mounted.
  const workspace = useWorkspace()
  // Trust level for the next turn. `full` means "I trust this workspace": a
  // reference outside it is read without a card. Remembered across reloads so
  // the answer to "do you trust this folder" is not asked again every launch.
  const [permission, setPermission] = useState<PermissionMode>(() => {
    try {
      const saved = window.localStorage.getItem(PERMISSION_KEY)
      if (saved === 'readonly' || saved === 'medium' || saved === 'high' || saved === 'full') {
        return saved
      }
    } catch {
      // A locked-down webview must not break the page over a preference.
    }
    return 'medium'
  })
  useEffect(() => {
    try {
      window.localStorage.setItem(PERMISSION_KEY, permission)
    } catch {
      // Same as above: best effort only.
    }
  }, [permission])
  // How hard the runtime should think. Travels with each turn rather than being
  // stored on the session: "think harder about this one" is a decision about the
  // question, and the picker must not need a new conversation to take effect.
  const [thinking, setThinking] = useState<ThinkingLevel>(storedThinking)
  useEffect(() => {
    try {
      window.localStorage.setItem(THINKING_KEY, thinking)
    } catch {
      // Best effort only, same as the permission picker.
    }
  }, [thinking])
  const live = useChatSession({
    enabled: !sample,
    agentId: pickedAgent || undefined,
    cwd: workspace.path ?? '',
    permission,
    thinking,
  })
  // The async model-switch flow below finishes after the reader may have moved
  // to a session, so it reads the latest hook state rather than a stale render.
  const liveRef = useRef(live)
  liveRef.current = live
  /** One sequence per session: a newer pick supersedes an older switch's UI. */
  const modelSwitchSeq = useRef(new Map<string, number>())
  /** Saves for one session run in pick order, never out of order. */
  const modelSwitchChains = useRef(new Map<string, Promise<void>>())
  /** Last model the host accepted for a session, for rollback of a later pick. */
  const committedModels = useRef(new Map<string, string>())
  /**
   * The pick a running turn could not take yet: the host refuses to rebind a
   * session with a run in flight. Saved when that turn ends, and only for the
   * conversation it was chosen in.
   */
  const pendingModelSwitch = useRef<{ sessionId: string; choice: ModelChoice; epoch: number } | null>(
    null,
  )
  /** The save in flight for a waiting pick, so a send or the queue can wait on it. */
  const modelSwitchApply = useRef<{ sessionId: string; promise: Promise<void> } | null>(null)
  // One value decides which conversation is on screen: the shared history's
  // `activeId`. The sidebar sets it, the page follows; a turn that creates a
  // session publishes its id back so the list can highlight it.
  const currentId = live.current?.session.id ?? null
  // Drafts follow the conversation: text and attachments typed here stay with
  // the session they were typed in, instead of sliding into whichever history
  // row is opened next. The blank page gets its own bucket until the first send
  // creates a real session id. The map itself lives inside `Composer` so a
  // keystroke never re-renders this transcript/header/rail tree.
  const draftKey = sample ? '__sample__' : currentId ?? '__new__'
  // A model rejects the levels it did not declare, and `--thinking xhigh` on a
  // model that caps at `high` is a failed turn, not an experiment. The choice is
  // clamped in the state, not just in the menu, so the level the picker shows
  // and the level the next turn carries are the same value.
  useEffect(() => {
    setThinking((current) =>
      clampThinkingLevel(current, supportedThinkingLevels(live.model?.thinkingLevels)),
    )
  }, [live.model?.thinkingLevels])
  // Which process rows the reader has opened in the live turn. The scope is the
  // conversation itself: two sessions open in this window never share a row,
  // and a conversation switch starts from the folded default again.
  const liveDisclosure = useActivityDisclosure(live.current?.session.id ?? 'live')
  const history = useChatHistory()

  useEffect(() => {
    if (handoffSeen.current) return
    const params = new URLSearchParams(location.search)
    if (params.get('meetingHandoff') !== '1') return
    // The flag is consumed once per page, and dropped from the address right
    // away: a reload, a bookmark or a second visit must not insert again.
    handoffSeen.current = true
    const pending = takePendingHandoff()
    if (pending) {
      // The notes belongs in a conversation of its own: the page may still be
      // showing the one from yesterday, and drafting the meeting into it would
      // bury the request under that history. Both stores have to start over:
      // clearing only the chat view leaves the sidebar's remembered id in
      // localStorage, and the provider adopts it again on entering `/chat`, so
      // the next send recreates the old conversation. `history.startNew` clears
      // that id and bumps the request counters; the draft below opens the new
      // session when it is sent.
      history.startNew()
      live.startNew()
      setHandoff(pending)
    }
    navigate('/chat', { replace: true })
  }, [location.search, navigate, history.startNew, live.startNew])
  // The catalog is already loaded for the composer's model picker; its skill
  // rows are the same ones the host resolves when a turn is sent.
  const catalog = useCatalog(!sample)
  const narrow = useNarrow()
  // The rail starts closed on purpose: it is reference material for the turn,
  // not part of the conversation, and an always-open panel took a third of the
  // window before the reader asked for it. The header toggle is the only way in.
  const [railOpen, setRailOpenState] = useState(false)
  const [railTab, setRailTab] = useState<RailTab>('browser')
  // The turn the rail sent the reader back to; highlighted briefly so the jump
  // is visible instead of leaving them to guess which bubble moved.
  const [focusedRun, setFocusedRun] = useState<string | null>(null)
  // The file the reader asked to look at, and where its path came from. One from
  // a turn's outputs is read against the session's project; a path the answer
  // named is read as-is, because it may sit anywhere on the disk. It opens in
  // the right pane, not over the conversation: a dialog hid the answer the file
  // was supposed to explain.
  const [preview, setPreview] = useState<{
    path: string
    origin: 'session' | 'path'
  } | null>(null)
  // How wide the right pane is. Reference material wants width; a file list
  // does not, and the reader is the one who knows which is on screen.
  const [railWidth, setRailWidthState] = useState(() => readRailWidth())
  const setRailWidth = (width: number) => {
    setRailWidthState(width)
    writeRailWidth(width)
  }
  // Browser tab strip state is shared by the native host (events/commands) and
  // the iframe fallback (local tabs). `browserUrl` stays the address the
  // address bar shows; the native host remains the source of truth whenever it
  // answers with a snapshot.
  const [browserUrl, setBrowserUrl] = useState('')
  const [browserTabs, setBrowserTabs] = useState<BrowserTabInfo[]>([])
  const [browserActiveId, setBrowserActiveId] = useState<string | null>(null)
  const browserTabsRef = useRef<BrowserTabInfo[]>([])
  const browserActiveIdRef = useRef<string | null>(null)
  const browserUrlRef = useRef('')
  const localTabSeqRef = useRef(0)
  browserTabsRef.current = browserTabs
  browserActiveIdRef.current = browserActiveId
  browserUrlRef.current = browserUrl
  const noticeRef = useRef<((message: string) => void) | null>(null)

  const commitBrowserTabs = useCallback((tabs: BrowserTabInfo[], activeId: string | null) => {
    const normalized = tabs.map((tab) => ({ ...tab, active: tab.id === activeId }))
    browserTabsRef.current = normalized
    browserActiveIdRef.current = activeId
    setBrowserTabs(normalized)
    setBrowserActiveId(activeId)
    const active = normalized.find((tab) => tab.id === activeId)
    setBrowserUrl(active?.url ?? '')
  }, [])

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

  const refreshNativeBrowserTabs = useCallback(() => {
    if (browserPaneMode() !== 'native') return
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
      .catch((cause: unknown) =>
        noticeRef.current?.(cause instanceof Error ? cause.message : String(cause)),
      )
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
        .catch((cause: unknown) =>
          noticeRef.current?.(cause instanceof Error ? cause.message : String(cause)),
        )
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
        .catch((cause: unknown) =>
          noticeRef.current?.(cause instanceof Error ? cause.message : String(cause)),
        )
    },
    [applyBrowserTabs, removeLocalBrowserTab],
  )

  // The agent can open a page through the bridge without touching this page.
  // The pane is the only place the user can see it, so the pane comes forward.
  useEffect(() => {
    let disposed = false
    let unlisten: (() => void) | null = null
    void listenHost<BrowserShowPayload>(BROWSER_SHOW_EVENT, (payload) => {
      const url = typeof payload?.url === 'string' ? payload.url : ''
      if (!url) return
      const tabId = typeof payload?.tabId === 'string' && payload.tabId ? payload.tabId : undefined
      setRailOpen(true)
      setRailTab('browser')
      openLocalBrowserUrl(url, tabId)
      if (browserPaneMode() === 'native') refreshNativeBrowserTabs()
    })
      .then((cleanup) => {
        if (disposed) cleanup()
        else unlisten = cleanup
      })
      .catch(() => {
        // Without the event bridge the pane still works; it just does not come
        // forward on its own.
      })
    return () => {
      disposed = true
      if (unlisten) unlisten()
    }
  }, [openLocalBrowserUrl, refreshNativeBrowserTabs])

  // Restore an existing host tab strip when the pane mounts, and follow every
  // later change the host pushes. Iframe mode has no native tabs to follow.
  useEffect(() => {
    if (sample || browserPaneMode() !== 'native') return
    let disposed = false
    let unlisten: (() => void) | null = null
    void listenHost<BrowserTabsState>(BROWSER_TABS_EVENT, (payload) => {
      if (!disposed) applyBrowserTabs(payload)
    })
      .then((cleanup) => {
        if (disposed) cleanup()
        else unlisten = cleanup
      })
      .catch(() => {
        // Older host without the tab event: the snapshot below still works.
      })
    void fetchBrowserTabs()
      .then((state) => {
        if (!disposed) applyBrowserTabs(state)
      })
      .catch(() => undefined)
    return () => {
      disposed = true
      if (unlisten) unlisten()
    }
  }, [sample, applyBrowserTabs])

  // Cmd/Ctrl+T opens a tab and Cmd/Ctrl+W closes the active one while the
  // browser pane is the visible rail pane.
  useEffect(() => {
    if (sample || !railOpen || railTab !== 'browser') return
    const onKeyDown = (event: globalThis.KeyboardEvent) => {
      if (!(event.metaKey || event.ctrlKey) || event.altKey || event.shiftKey) return
      const key = event.key.toLowerCase()
      if (key === 't') {
        event.preventDefault()
        newBrowserTab()
        return
      }
      if (key !== 'w') return
      event.preventDefault()
      const activeId =
        browserActiveIdRef.current ??
        browserTabsRef.current.find((tab) => tab.active)?.id ??
        null
      if (activeId) {
        closeBrowserTab(activeId)
      } else if (browserUrlRef.current) {
        commitBrowserTabs([], null)
        if (browserPaneMode() === 'native') void browserClose().catch(() => undefined)
      }
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [sample, railOpen, railTab, newBrowserTab, closeBrowserTab, commitBrowserTabs])

  const closePreview = useCallback(() => {
    setPreview(null)
    setRailTab('artifacts')
  }, [])

  /** Read a file in the preview pane. `origin` says how to resolve its path. */
  const showPreview = useCallback((path: string, origin: 'session' | 'path' = 'session') => {
    setPreview({ path, origin })
    setRailOpen(true)
    setRailTab('file')
  }, [])

  /**
   * Open a written file in the pane that can actually show it.
   *
   * An HTML artifact is a page, not a document: a generated report needs its
   * own scripts and its relative stylesheets and images, which only the pane's
   * real webview gives it. So it goes to the browser tab. Everything else is
   * content to read and stays in the preview pane, which renders it without
   * executing anything. A file the browser cannot show falls back to the
   * preview, so a click never ends on a blank page.
   *
   * `origin` is `path` for a file the answer named: that path is absolute and may
   * be outside the project, so the preview pane reads it without a session.
   */
  const openPreview = useCallback((path: string, origin: 'session' | 'path' = 'session') => {
    if (!previewOpensInBrowser(path)) {
      showPreview(path, origin)
      return
    }
    setPreview(null)
    setRailOpen(true)
    setRailTab('browser')
    void browserOpenFile(path)
      .then((url) => {
        const next = typeof url === 'string' ? url : ''
        if (!next) return
        setBrowserUrl(next)
        const applyLocal = () => {
          const id = `local-${++localTabSeqRef.current}`
          const current = browserTabsRef.current
          commitBrowserTabs(
            [...current.map((tab) => ({ ...tab, active: false })), { id, url: next, title: '', active: true }],
            id,
          )
        }
        if (browserPaneMode() === 'iframe') {
          applyLocal()
          return
        }
        void fetchBrowserTabs()
          .then((state) => {
            if (!applyBrowserTabs(state) || browserTabsRef.current.length === 0) applyLocal()
          })
          .catch(() => applyLocal())
      })
      .catch((cause: unknown) => {
        showPreview(path, origin)
        noticeRef.current?.(cause instanceof Error ? cause.message : String(cause))
      })
  }, [showPreview, applyBrowserTabs, commitBrowserTabs])

  /** The same, for a path chip in an answer: resolved as it was written. */
  const openPathLink = useCallback((path: string) => openPreview(path, 'path'), [openPreview])

  const onThreadContextMenu = (event: React.MouseEvent<HTMLDivElement>) => {
    const target = event.target as Element | null
    // File chips own the right click; a stale selection elsewhere in the
    // bubble must not stack the text menu on top of the file menu.
    if (
      target?.closest?.(
        '[data-testid="chat-file-link"], [data-testid="chat-message-file"]',
      )
    ) {
      setSelectionMenu(null)
      return
    }
    const selection = window.getSelection()
    const text = selection?.toString() ?? ''
    const anchor = selection?.anchorNode
    if (!text.trim() || !anchor || !threadRef.current?.contains(anchor)) {
      setSelectionMenu(null)
      return
    }
    event.preventDefault()
    setSelectionMenu({ x: event.clientX, y: event.clientY, text })
  }

  // The thread follows the answer until the reader scrolls away. A separate
  // expected value distinguishes our own `scrollTop` writes from theirs.
  const threadRef = useRef<HTMLDivElement>(null)
  const tailRef = useRef<HTMLDivElement>(null)
  const placementObserverRef = useRef<ResizeObserver | null>(null)
  const placementStopRef = useRef<(() => void) | null>(null)
  const followRef = useRef(true)
  const expectedScrollRef = useRef<number | null>(null)
  const skipFollowRef = useRef(false)
  const lastUserIdRef = useRef<string | null>(null)
  const ignoreScrollUntilRef = useRef(0)
  // The row the reader is on while they are away from the tail. It is kept up
  // to date on every reader scroll and put back after async content or width
  // changes so loading a ledger or expanding an image cannot move what they are
  // reading. `readingAnchorBaseRef` is the scroll position at the moment the
  // anchor was captured; the difference to `anchorPosition(node, anchor)` is
  // the layout movement above the row, never the reader's own scroll distance.
  const readingAnchorRef = useRef<ScrollAnchor | null>(null)
  const readingAnchorBaseRef = useRef(0)
  // Layout movement above the anchor seen while the reader was scrolling. It
  // is applied to the current scroll position only after the reader settles.
  const pendingLayoutDeltaRef = useRef(0)
  const readingRestoreTimerRef = useRef(0)
  const flushDeferredRestoreRef = useRef<() => void>(() => undefined)
  const lastScrollTopRef = useRef(0)
  // Timestamp of a reader gesture whose scroll event has not arrived yet, so
  // layout restoration does not fight the gesture's own scrolling.
  const lastReaderGestureRef = useRef(0)
  // Latest reader activity, either an input gesture or a scroll event that is
  // not our own write. It stays warm for READING_SCROLL_QUIET_MS.
  const lastReaderActivityRef = useRef(0)
  const scrollbarDragRef = useRef(false)
  const stopPlacement = useCallback(() => {
    placementStopRef.current?.()
    placementStopRef.current = null
    placementObserverRef.current?.disconnect()
    placementObserverRef.current = null
  }, [])
  /** Write our own scroll position and remember it as the write we expect. */
  const writeOwnScroll = useCallback((node: HTMLElement, value: number) => {
    expectedScrollRef.current = value
    lastScrollTopRef.current = value
    node.scrollTop = value
  }, [])

  const clearDeferredRestore = useCallback(() => {
    if (readingRestoreTimerRef.current) {
      window.clearTimeout(readingRestoreTimerRef.current)
      readingRestoreTimerRef.current = 0
    }
  }, [])

  /** True while a wheel/touch/keyboard/scrollbar/scroll gesture is still live. */
  const readerIsActive = useCallback(() => {
    if (scrollbarDragRef.current) return true
    if (lastReaderActivityRef.current <= 0) return false
    return Date.now() - lastReaderActivityRef.current < READING_SCROLL_QUIET_MS
  }, [])

  /** Record the row currently under the reader's eye and the scroll position. */
  const rememberReadingAnchor = useCallback((node: HTMLElement | null) => {
    const anchor = captureAnchor(node)
    readingAnchorRef.current = anchor
    readingAnchorBaseRef.current = anchor && node ? node.scrollTop : 0
    return anchor
  }, [])

  /** Refresh the same anchor row after layout moved, without rescanning all rows. */
  const refreshReadingAnchor = useCallback(
    (node: HTMLElement) => {
      const anchor = readingAnchorRef.current
      if (!anchor) return rememberReadingAnchor(node)
      const offset = anchorOffsetFor(node, anchor.id)
      if (offset === null) return rememberReadingAnchor(node)
      const next = { id: anchor.id, offset }
      readingAnchorRef.current = next
      readingAnchorBaseRef.current = node.scrollTop
      return next
    },
    [rememberReadingAnchor],
  )

  const resetReadingAnchor = useCallback(() => {
    readingAnchorRef.current = null
    readingAnchorBaseRef.current = 0
    pendingLayoutDeltaRef.current = 0
    clearDeferredRestore()
  }, [clearDeferredRestore])

  /**
   * Apply a measured layout delta to the reader's current scroll position.
   * Never restores an absolute scroll position captured in the past.
   */
  const applyReadingAnchorDelta = useCallback((node: HTMLElement, delta: number) => {
    if (!Number.isFinite(delta) || Math.abs(delta) <= 0.5) return
    const before = node.scrollTop
    const next = Math.max(0, Math.min(bottomOffset(node), before + delta))
    if (Math.abs(next - before) <= 0.5) return
    expectedScrollRef.current = next
    lastScrollTopRef.current = next
    node.scrollTop = next
  }, [])

  const scheduleDeferredRestore = useCallback(() => {
    clearDeferredRestore()
    const now = Date.now()
    const last = Math.max(
      lastReaderActivityRef.current,
      scrollbarDragRef.current ? now : 0,
    )
    const delay = Math.max(16, READING_SCROLL_QUIET_MS - (now - last) + 20)
    readingRestoreTimerRef.current = window.setTimeout(() => {
      flushDeferredRestoreRef.current()
    }, delay)
  }, [clearDeferredRestore])

  const markReaderActivity = useCallback(
    (at = Date.now()) => {
      lastReaderActivityRef.current = at
      // A reader gesture supersedes any pending write marker: the next scroll
      // event belongs to the reader even if it lands near the old value.
      expectedScrollRef.current = null
      if (Math.abs(pendingLayoutDeltaRef.current) > 0.5) scheduleDeferredRestore()
    },
    [scheduleDeferredRestore],
  )

  const restoreReadingAnchor = useCallback(
    (node: HTMLElement, force = false) => {
      if (followRef.current && !force) {
        resetReadingAnchor()
        return
      }
      const activeReader = readerIsActive()
      let delta = 0
      const anchor = readingAnchorRef.current
      if (anchor) {
        const position = anchorPosition(node, anchor)
        if (position !== null) delta = position - readingAnchorBaseRef.current
      }
      if (activeReader) {
        // While following, a forced restore (the rail resizing the column) has
        // nothing to compensate: the tail is already pinned.
        if (force && followRef.current) return
        // Do not write against an active scroll. Remember the layout movement
        // measured here and apply it only after the reader settles; refresh the
        // live anchor so no later render can restore an old absolute position.
        if (Math.abs(delta) > 0.5) pendingLayoutDeltaRef.current += delta
        if (Math.abs(pendingLayoutDeltaRef.current) > 0.5) scheduleDeferredRestore()
        refreshReadingAnchor(node)
        return
      }
      const total = pendingLayoutDeltaRef.current + delta
      pendingLayoutDeltaRef.current = 0
      clearDeferredRestore()
      if (Math.abs(total) > 0.5) applyReadingAnchorDelta(node, total)
      refreshReadingAnchor(node)
    },
    [
      applyReadingAnchorDelta,
      clearDeferredRestore,
      readerIsActive,
      refreshReadingAnchor,
      resetReadingAnchor,
      scheduleDeferredRestore,
    ],
  )

  const flushDeferredRestore = useCallback(() => {
    readingRestoreTimerRef.current = 0
    const node = threadRef.current
    if (!node || followRef.current) {
      resetReadingAnchor()
      return
    }
    if (readerIsActive()) {
      scheduleDeferredRestore()
      return
    }
    let total = pendingLayoutDeltaRef.current
    const anchor = readingAnchorRef.current
    if (anchor) {
      const position = anchorPosition(node, anchor)
      if (position !== null) total += position - readingAnchorBaseRef.current
    }
    pendingLayoutDeltaRef.current = 0
    if (Math.abs(total) > 0.5) applyReadingAnchorDelta(node, total)
    refreshReadingAnchor(node)
  }, [
    applyReadingAnchorDelta,
    readerIsActive,
    refreshReadingAnchor,
    resetReadingAnchor,
    scheduleDeferredRestore,
  ])
  flushDeferredRestoreRef.current = flushDeferredRestore
  // While a sent message is rising into place the follow effect leaves the
  // scroller alone: a token arriving mid-animation would otherwise snap it to
  // the destination and turn the lift back into a jump.
  const liftUntilRef = useRef(0)
  // Bumped when a conversation opens or another message is sent: a lift that is
  // still running belongs to the transcript it started in.
  const liftToken = useRef(0)
  /**
   * Opening or closing the rail re-wraps the prose, so pixels move even though
   * the reader did not. The row under the reader's eye is captured first and
   * put back once the column has its final width (the layout no longer
   * animates, so that is a single frame).
   */
  const railAnchorRef = useRef<ScrollAnchor | null>(null)
  const setRailOpen = useCallback((next: boolean | ((open: boolean) => boolean)) => {
    const node = threadRef.current
    const anchor = captureAnchor(node)
    railAnchorRef.current = anchor
    // Keep any pending layout delta: it is a translation independent of the
    // row chosen to measure the rail re-wrap. Refreshing the anchor here must
    // not lose the movement already owed to the reader.
    readingAnchorRef.current = anchor
    readingAnchorBaseRef.current = anchor && node ? node.scrollTop : 0
    setRailOpenState(next)
  }, [])

  // The bubble that was just sent, for the one-shot rise animation. State, not
  // a class toggled behind React's back: the next render would drop that class
  // halfway through the animation.
  const [freshId, setFreshId] = useState<string | null>(null)
  const freshTimer = useRef<number | null>(null)
  /**
   * The ring that marks the turn the rail jumped to.
   *
   * It needs a real run on both sides. Messages copied into a branch carry no
   * run id, and `null === undefined` was true, so every message in a forked
   * conversation was ringed at once — a page of boxes.
   */
  const focusRing = (runId: string | null | undefined) =>
    focusedRun !== null && runId != null && focusedRun === runId ? ' is-focused' : ''
  const [dialog, setDialog] = useState<ChatDialogKind>(null)
  const [historyOpen, setHistoryOpen] = useState(false)
  const [notice, setNotice] = useState('')
  // Actions that write a file need a visible answer: the screen-reader notice
  // above is deliberately invisible, so an export looked like it did nothing
  // even though the file was on disk. This toast shows for a few seconds.
  const [toast, setToast] = useState<{ message: string; path?: string } | null>(null)
  /** The reader is above the live tail, so the jump-back button is visible. */
  const [scrollAway, setScrollAway] = useState(false)
  // Sub-agents: the composer-row control counts them, the floating panel shows
  // one. Archived ids are per conversation and only hide rows — nothing about
  // the ledger changes.
  const [subAgentOpen, setSubAgentOpen] = useState(false)
  const [subAgentActive, setSubAgentActive] = useState<string | null>(null)
  const [archivedAgents, setArchivedAgents] = useState<string[]>([])
  const [workers, setWorkers] = useState<WorkerInfo[]>([])
  // Host-owned native run status/controls. Polling is throttled and active only
  // while the sub-agent panel or drawer is visible; sample mode never polls.
  const nativeSubagents = useNativeSubagents({
    sessionId: sample ? null : currentId,
    sample,
    active: !sample && Boolean(currentId) && (subAgentOpen || subAgentActive !== null),
  })
  // Messages written while a turn is streaming. They live in the history
  // provider keyed by conversation, so switching conversations, leaving the
  // page and coming back keeps them; sample mode keeps a local copy.
  const [sampleQueue, setSampleQueue] = useState<QueuedTurn[]>([])
  const queue = sample ? sampleQueue : history.queueFor(currentId)
  /** Context compaction is in flight; the composer queues behind it as well. */
  const [compactingContext, setCompactingContext] = useState(false)
  /** A queued message handed back to the composer for editing. */
  const [draftRequest, setDraftRequest] = useState<{ id: number; text: string; refs: ContextRef[] } | null>(null)
  /** Text selected in the transcript, with the pointer where the menu opened. */
  const [selectionMenu, setSelectionMenu] = useState<{ x: number; y: number; text: string } | null>(null)
  /** Selected transcript text waiting to be inserted into the composer. */
  const [insertRequest, setInsertRequest] = useState<{ id: number; text: string } | null>(null)
  const dialogTrigger = useRef<HTMLElement | null>(null)
  const railToggle = useRef<HTMLButtonElement>(null)
  const historyToggle = useRef<HTMLButtonElement>(null)

  useEffect(() => {
    // Narrowing the window turns the rail into a drawer over the thread, so it
    // closes; widening never re-opens it — the toggle stays the reader's call.
    if (narrow) setRailOpen(false)
  }, [narrow])

  // Publishing is one-way and one-shot per id. Without the memo, pressing "new
  // conversation" put the old id straight back: the sidebar cleared `activeId`,
  // but this effect still saw `currentId` (the page had not unmounted it yet)
  // and re-published it, so the select effect loaded the old session again and
  // the "new" page showed the previous conversation.
  const publishedId = useRef<string | null>(null)
  // Opening an old conversation also says which project the reader is in: the
  // next conversation should start where that one ran, not wherever the window
  // happened to point before.
  const adoptWorkspace = workspace.adopt
  const sessionProject = live.current?.session.projectPath ?? null
  useEffect(() => {
    if (sample || !sessionProject) return
    adoptWorkspace(sessionProject)
  }, [sample, sessionProject, adoptWorkspace])

  useEffect(() => {
    if (sample) return
    if (!currentId || currentId === publishedId.current) return
    publishedId.current = currentId
    if (currentId !== history.activeId) history.setActive(currentId)
  }, [sample, currentId, history])

  // Opening a conversation is a request, not a comparison of ids.
  //
  // `activeId` has two writers. The reader writes it through a counted request
  // (`switchSeq`): a history row, "new conversation", a fork. This page writes
  // it too, in the publish effect above, so that a session a send just created
  // is the one the sidebar highlights. Only the first kind — or a first load,
  // where nothing is on screen yet and a stored id is all there is — means
  // "load this conversation".
  //
  // Reading every id change as a request made those two writers fight. With the
  // page on B and a stale `activeId = A` in the same commit, publishing
  // scheduled `activeId = B` while this effect selected A; selecting A moved the
  // page to A, the publish effect then wrote A, this effect then selected the
  // stale B — and the page alternated between the two conversations, with the
  // loading placeholder in between, for as long as it was left open. A mismatch
  // between the page's own current id and `activeId` is never a request: it is
  // this page's id in flight to the sidebar.
  //
  // The old test — "is the requested id already the one on screen?" — dropped
  // real clicks. Click Beta while Alpha's ledger read is in flight, then click
  // Alpha again to stay where you are: the id matched, nothing ran, and Beta's
  // read landed and took the view, so the click that said "stay here" was the
  // one that lost. `switchSeq` counts every open request, including the one for
  // the row already on screen, so each click supersedes the read it interrupts.
  //
  // The request is also tracked to its answer: until the ledger hands the
  // conversation over there is nothing to draw, and any placeholder would speak
  // for a thread the page has not read yet. The counter stops a superseded read
  // from clearing the flag of the one that replaced it. `opening` is therefore
  // only ever raised for a `live.select` that really ran.
  const [opening, setOpening] = useState(false)
  const openingSeq = useRef(0)
  const seenOpen = useRef(history.switchSeq)
  useEffect(() => {
    if (sample) return
    const requested = history.activeId
    const asked = history.switchSeq !== seenOpen.current
    seenOpen.current = history.switchSeq
    if (!requested) {
      setOpening(false)
      return
    }
    // Only a counted request, or the first load (nothing open yet), may load a
    // conversation. Everything else is this page's own published id arriving
    // late, and selecting it would undo the conversation that is already here.
    if (!asked && currentId !== null) return
    const request = openingSeq.current + 1
    openingSeq.current = request
    setOpening(true)
    void live.select(requested).finally(() => {
      if (openingSeq.current === request) setOpening(false)
    })
  }, [sample, history.activeId, history.switchSeq, currentId, live.select])

  // A running turn exists only in the ledger until the sidebar asks for the
  // list again. `session_open` writes the row immediately, but the panel kept
  // the list it read at startup, so a long run looked like it had never
  // produced a conversation. Refresh when the turn starts and keep a slow tick
  // while it runs so the row and its preview track the work.
  const refreshHistory = history.refresh
  const setRunningId = history.setRunningId
  const runningId = history.runningId
  // `runningId` is only the instant hint between sending and the first ledger
  // read. The ledger's `status === running` owns the spinner for the rest of
  // the turn: it survives switching away and clears when the host ends the run.
  // The hint is per conversation, like the turn itself — leaving a running
  // conversation hands its row back to the ledger instead of pinning the
  // spinner on whichever conversation the reader opened next.
  const hintedRun = useRef<string | null>(null)
  useEffect(() => {
    if (sample) return
    if (live.running && currentId) {
      // Only claim the hint when this view starts running this conversation;
      // the provider may clear it when the ledger ends the turn, and re-hinting
      // on every runningId change would fight that decision.
      if (hintedRun.current !== currentId) {
        hintedRun.current = currentId
        setRunningId(currentId)
      }
      return
    }
    if (!live.running && (hintedRun.current || runningId)) {
      // A hint outlives this mount in the provider, so returning here after a
      // turn ended while the chat page was away finds a stale hint with no
      // local ref of its own. The view is idle, so the hint goes and the ledger
      // row status takes the spinner from here — read now, because a list where
      // nothing looks running stops ticking.
      hintedRun.current = null
      if (runningId) setRunningId(null)
      void refreshHistory()
    }
  }, [sample, live.running, currentId, runningId, setRunningId, refreshHistory])
  useEffect(() => {
    if (sample || !live.running) return
    // One immediate read so the row and its preview track the new turn; the
    // provider keeps ticking after that, independent of which page is open.
    void refreshHistory()
  }, [sample, live.running, refreshHistory])

  // "New conversation" from the sidebar is a counted request, not just a null
  // id: the id is briefly null while a new session is being created, and that
  // is not a reason to drop the turn in flight.
  const seenNew = useRef(history.newSeq)
  useEffect(() => {
    if (sample || history.newSeq === seenNew.current) return
    seenNew.current = history.newSeq
    live.startNew()
  }, [sample, history.newSeq, live.startNew])

  // Leaving a conversation for another one closes the rail on the browser tab.
  // The pane is a native view placed over the DOM, so it cannot follow the
  // reader: left open it keeps the previous conversation's page floating over
  // the new thread (and over the next one after that).
  //
  // Keyed on `history.switchSeq` because every way of leaving a conversation —
  // the shell's list, the drawer's list, a new one, a model change — goes
  // through it, while the runtime opening a page on its own (`browser-show`)
  // does not.
  const seenSwitch = useRef(history.switchSeq)
  useEffect(() => {
    if (sample || history.switchSeq === seenSwitch.current) return
    seenSwitch.current = history.switchSeq
    if (railTab === 'browser') setRailOpen(false)
  }, [sample, history.switchSeq, railTab])

  useEffect(() => {
    if (!narrow || !railOpen) return
    const onKeyDown = (event: globalThis.KeyboardEvent) => {
      if (event.key !== 'Escape') return
      event.preventDefault()
      setRailOpen(false)
      window.setTimeout(() => railToggle.current?.focus(), 0)
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [narrow, railOpen])

  useEffect(() => {
    if (!historyOpen) return
    const onKeyDown = (event: globalThis.KeyboardEvent) => {
      if (event.key !== 'Escape') return
      event.preventDefault()
      setHistoryOpen(false)
      window.setTimeout(() => historyToggle.current?.focus(), 0)
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [historyOpen])

  const showNotice = useCallback((message: string) => setNotice(message), [])
  const showToast = useCallback((message: string, path?: string) => {
    setToast(path ? { message, path } : { message })
    window.setTimeout(
      () =>
        setToast((current) =>
          current?.message === message && current.path === path ? null : current,
        ),
      7000,
    )
  }, [])
  // The pane's controls are created once; the notice handler they call may be
  // replaced by a later render, so they read it through a ref.
  noticeRef.current = showNotice

  // The app-wide text editing menu lives in AppProviders, above this page; its
  // copy/paste failure notices still land in the chat status for the composer's
  // existing feedback contract.
  useEffect(() => {
    const onTextMenuNotice = (event: Event) => {
      const message = (event as CustomEvent<unknown>).detail
      if (typeof message === 'string' && message) noticeRef.current?.(message)
    }
    document.addEventListener(TEXT_CONTEXT_MENU_NOTICE_EVENT, onTextMenuNotice)
    return () => document.removeEventListener(TEXT_CONTEXT_MENU_NOTICE_EVENT, onTextMenuNotice)
  }, [])

  // One object for the pane's whole life. It is the effect dependency that
  // places the native view, so a new object per render would park the page
  // off-screen and bring it back on every keystroke — the flicker.
  const browserControl = useMemo(
    () => ({
      // On a platform that cannot place a native view the pane draws the page
      // in a frame, and the address alone drives it — calling the host commands
      // would only raise errors nobody can act on ("bounds" runs on every
      // resize).
      open: (url: string) => {
        openLocalBrowserUrl(url)
        if (browserPaneMode() === 'iframe') return
        void browserOpen(url).catch((cause: unknown) =>
          noticeRef.current?.(cause instanceof Error ? cause.message : String(cause)),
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
      // A wheel that lands on the pane while the app holds focus: hand it to
      // the page, which is where the reader expects the content to move.
      scroll: (dy: number) => {
        if (browserPaneMode() === 'iframe') return
        void browserScroll(dy).catch(() => undefined)
      },
      // A placement hint, not something the reader asked for: a host that
      // cannot place it (no desktop, a closed window) must not raise into the
      // page.
      bounds: (rect: { x: number; y: number; w: number; h: number }) => {
        if (browserPaneMode() === 'iframe') return
        void browserBounds(rect).catch(() => undefined)
      },
    }),
    [commitBrowserTabs, openLocalBrowserUrl],
  )


  // Jumping from a rail row to the turn it came from. The highlight is cleared
  // by a timer, so a second jump does not leave two rows lit.
  //
  // The run id is the precise key, but it is not always paintable: while a turn
  // is starting, the bubble on screen is the optimistic message, which has no
  // run id yet (the host only returns it when the turn ends). The rail, on the
  // other hand, already read the stored row — so a click there used to answer
  // "找不到该轮对话" about a turn the reader was watching. Hence the fallback by
  // turn index, which the row prints anyway.
  const jumpToTurn = useCallback((runId: string, turn?: number) => {
    const thread = document.querySelector('[data-testid="chat-thread"]')
    const rows = thread
      ? Array.from(thread.querySelectorAll<HTMLElement>('[data-run]'))
      : []
    let target = runId ? rows.find((node) => node.dataset.run === runId) : undefined
    if (!target && turn && turn > 0) {
      const bubbles = thread
        ? Array.from(thread.querySelectorAll<HTMLElement>('[data-testid="chat-message-user"]'))
        : []
      target = bubbles[turn - 1]
    }
    if (!target) {
      showNotice(t('chat.rail.turnMissing'))
      return
    }
    // A jump is reader navigation: stop following and keep layout restoration
    // from pulling the page back to the turn that was being read before.
    const now = Date.now()
    lastReaderGestureRef.current = now
    markReaderActivity(now)
    stopPlacement()
    followRef.current = false
    resetReadingAnchor()
    // `scrollIntoView` is absent in the test DOM and in some webviews; the
    // highlight still lands, so a missing scroll must not abort the jump.
    target.scrollIntoView?.({ block: 'center' })
    const run = target.dataset.run
    if (!run) {
      // The bubble has no run id yet (the turn has not been written back), so
      // the class is the only handle on it. React drops it on the next render,
      // which is what the timer would have done anyway.
      target.classList.add('is-focused')
      window.setTimeout(() => target.classList.remove('is-focused'), 2400)
      return
    }
    setFocusedRun(run)
    window.setTimeout(() => setFocusedRun((current) => (current === run ? null : current)), 2400)
  }, [showNotice, markReaderActivity, stopPlacement, resetReadingAnchor, t])

  // A `[n]` marker is a real link to the sources pane: the number in the text
  // and the number in the rail are the same number, from the same read.
  const showSource = useCallback(() => {
    setRailOpen(true)
    setRailTab('sources')
  }, [])

  // A question the runtime asked on its own. The run is blocked until the
  // answer is back, so it travels straight to the host instead of queueing
  // behind the turn that is waiting for it.
  const answerUi = useCallback(
    (request: UiRequest, answer: UiAnswer) => {
      void live.answerUi(request, answer)
    },
    [live.answerUi],
  )

  // One export, with the overwrite confirm the store requires: the host refuses
  // to replace a file until the person says so, and the dialog stays open with
  // the reason when it fails.
  const runExport = async ({ format, includeTools, includeThinking }: ExportRequest) => {
    const done = (path: string, fileName: string, bytes: number) => {
      const message = t('chat.export.saved', { path })
      // The file is written under the app's data dir — without a visible path
      // the reader cannot find it and the action looks like it did nothing.
      showToast(message, path)
      return { ok: true, message, path, fileName, bytes }
    }
    try {
      const report = await live.exportSession(format, { includeTools, includeThinking })
      return done(report.path, report.fileName, report.bytes)
    } catch (cause) {
      const message = describeSessionError(cause)
      if (!message.includes('already exists')) return { ok: false, message }
      const confirmed =
        typeof window.confirm === 'function' ? window.confirm(t('chat.export.overwrite')) : false
      if (!confirmed) return { ok: false, message: t('chat.export.cancelled') }
      try {
        const report = await live.exportSession(format, {
          includeTools,
          includeThinking,
          overwrite: true,
        })
        return done(report.path, report.fileName, report.bytes)
      } catch (retry) {
        return { ok: false, message: describeSessionError(retry) }
      }
    }
  }

  // Live mode is the real desktop path: the ledger holds the conversation.
  // Sample mode keeps the prototype data and every control inert.
  // The composer waits for the model list: a chat with no model can only fail.
  const liveReady = !sample && live.status === 'ready' && live.models.length > 0
  const liveSession = live.current?.session ?? null
  // A conversation that does not exist yet. Nothing has been said, so there is
  // no transcript to scroll: the page becomes a welcome screen — where it will
  // run, then the field — instead of a large empty column with a field pinned
  // to the bottom.
  const blankPage = liveReady && liveSession === null
  // Who is speaking. A session opened with a saved agent answers under that
  // agent's own name and avatar; a session running a plain model answers as
  // Anvil. The session row remembers the agent *slug* it was opened with, so a
  // conversation resumed days later still shows the right name.
  //
  // The built-in default agent only signs as Anvil while it still carries its
  // stock name. Rename it (say to "bot") and it is a persona of its own: the
  // new name and chosen avatar must show up everywhere, otherwise a saved
  // system prompt appears to take effect while the header stubbornly says
  // "Anvil" — exactly the report this fixes.
  const sessionAgent = useMemo(() => {
    const slug = liveSession?.agentId
    if (!slug) return null
    const agent = live.agents.find((item) => item.slug === slug)
    if (!agent) return null
    const stockDefault = agent.isDefault && (agent.name === 'Default Agent' || agent.name === 'Anvil')
    return stockDefault ? null : agent
  }, [liveSession?.agentId, live.agents])
  // Named agent when the conversation uses one, the product otherwise. "Anvil"
  // is a brand name, not copy: it is the same word in every language.
  const speakerName = sessionAgent?.name || 'Anvil'
  // The product keeps its own mark. A custom agent without a chosen avatar
  // falls back to the first letter of its name, which is what older rows did.
  const speakerAvatar = sessionAgent ? sessionAgent.avatar || '' : 'anvil'
  // The ring follows the model the next turn will use, including an agent
  // choice (an agent is a model plus its settings). pi's own number, when a
  // session has one, supplies the occupancy.
  const pickedModel = pickedAgent
    ? live.agents.find((agent) => agent.id === pickedAgent)
    : undefined
  const pickedModelChoice = pickedModel
    ? live.models.find(
        (choice) =>
          choice.runtimeId === pickedModel.runtimeId && choice.modelId === pickedModel.modelId,
      )
    : undefined
  // An existing conversation's binding is what actually runs the next turn;
  // the picker is only a choice until a switch saves (and a running turn is
  // never retargeted). A blank page follows the picker (or its named Bot).
  const boundModel = liveSession
    ? live.models.find(
        (choice) =>
          choice.runtimeId === liveSession.runtimeId && choice.modelId === liveSession.model,
      )
    : undefined
  const windowModel = liveSession
    ? boundModel
    : pickedModel
      ? pickedModelChoice ?? live.model
      : live.model
  // Models carry the true catalog window; saved agents keep an older preset
  // label that is only a last resort when no catalog model resolves at all.
  const windowAgent =
    pickedModel ?? (pickedAgent ? undefined : live.agents.find((agent) => agent.isDefault))
  const catalogWindow = declaredWindow(windowModel)
  const fallbackWindow =
    windowModel === null || windowModel === undefined
      ? parseWindowSize(windowAgent?.contextWindow)
      : 0
  const contextWindow = live.context?.contextWindow || catalogWindow || fallbackWindow
  const contextUsed = live.context?.tokens ?? null
  // A steer is stored as a user message *and* as an event of the running turn.
  // The event is what the transcript renders (it sits between the steps it
  // interrupted); printing the message as well would show it twice.
  const liveMessages = useMemo(
    () =>
      (live.current?.messages ?? EMPTY_MESSAGES).filter(
        (message) => !(message.meta as { steer?: boolean } | undefined)?.steer,
      ),
    [live.current?.messages],
  )
  // The stored ledger and the streaming timeline are two different render
  // paths. When a turn ends the host writes its assistant message before the
  // front-end clears `running`; without this guard both paths draw the *same*
  // run (one "settled", one "正在生成") for the whole await window. Own the
  // running run exclusively in the streaming bubble, exactly like a steer.
  // A steer may add a second run to the same stream, so every run id in the
  // live events counts as "being streamed".
  const streamingRunIds = useMemo(() => {
    if (!live.running) return EMPTY_RUN_IDS
    return new Set(
      live.turnEvents
        .map((event) => event.runId)
        .filter((id): id is string => Boolean(id)),
    )
  }, [live.running, live.turnEvents])
  const visibleMessages = useMemo(
    () =>
      liveMessages.filter(
        (message) =>
          !(message.role === 'assistant' && message.runId && streamingRunIds.has(message.runId)),
      ),
    [liveMessages, streamingRunIds],
  )

  // The rail mirrors the transcript the page draws: one bar per round, in
  // order. The preview is the reader's own question, and the clock is local.
  const minimapTurns = useMemo<MinimapTurn[]>(() => {
    if (sample) {
      return sampleChat.messages
        .filter((message): message is Extract<SampleMessage, { kind: 'user' }> => message.kind === 'user')
        .map((message) => ({
          id: `sample-${message.id}`,
          title: message.text,
          time: message.time,
        }))
    }
    const seen = new Set<string>()
    const turns: MinimapTurn[] = []
    for (const message of visibleMessages) {
      if (message.role !== 'user') continue
      const id = turnId(message)
      if (seen.has(id)) continue
      seen.add(id)
      // A worker's report is a turn too, but its preview is the worker, not the
      // wall of text it wrote.
      const wake = wakeOf(message.meta)
      turns.push({
        id,
        title: wake ? `↩ ${wake.agent}` : message.text,
        time: chatClock(message.createdAt),
      })
    }
    // While a turn is producing tokens its bar breathes, so the rail says the
    // answer is arriving even before the ledger has a row for it.
    if (turns.length > 0 && live.running) turns[turns.length - 1].streaming = true
    return turns
  }, [sample, visibleMessages, live.running])

  // The divider that says "compacting" is a placeholder: it holds the spot at
  // the end of the transcript and, when the ledger gains the outcome row, the
  // same spot shows the result. Without this the placeholder and the stored
  // row painted together for a frame, and then only the stored one remained —
  // which is what made the row seem to vanish.
  const compactSettled = Boolean(
    (visibleMessages[visibleMessages.length - 1]?.meta as { compaction?: string } | undefined)
      ?.compaction,
  )

  const lastUser = useMemo(() => {
    for (let index = visibleMessages.length - 1; index >= 0; index -= 1) {
      if (visibleMessages[index].role === 'user') return visibleMessages[index]
    }
    return undefined
  }, [visibleMessages])
  // Keyed by the user turn count and its words, not the row id or total
  // message count: the optimistic id is replaced and a finished turn appends an
  // assistant row, and neither of those is a new send. Keying on those made
  // completion re-run the send-lift animation and jump the page upward.
  const lastUserKey = useMemo(() => userPinKey(visibleMessages), [visibleMessages])

  const {
    storedParts,
    liveRunParts,
    usage: usageByRun,
    shownNotices,
    stopReasons,
  } = useRunDetail(liveSession?.id, live.running, live.turnEvents)
  /**
   * Each stored run's status, so a settled turn can be told from a lost one.
   *
   * The ledger on screen is the only source: a message whose run is missing
   * here, or whose row carries no trusted end state, stays `unverified` in the
   * row component, which then draws the original cards instead of guessing.
   */
  const runStatus = useMemo(() => {
    const map = new Map<string, RunStatus>()
    for (const run of live.current?.runs ?? []) map.set(run.id, run.status)
    return map
  }, [live.current?.runs])
  /**
   * The provider errors stored on failed runs, so a failure stays visible
   * after reload or switching conversations instead of only while the live
   * failure card is in memory.
   */
  const runErrors = useMemo(() => {
    const map: Record<string, string> = {}
    for (const run of live.current?.runs ?? []) {
      if (run.status !== 'failed') continue
      const message = typeof run.error === 'string' ? run.error.trim() : ''
      if (message !== '') map[run.id] = message
    }
    return map
  }, [live.current?.runs])
  /** Stored failure cards, minus the run whose live failure card is already shown. */
  const persistedRunErrors = useMemo(() => {
    const failure = live.turnFailure
    if (!failure) return runErrors
    let liveRunId = failure.runId ?? ''
    if (!liveRunId) {
      const match = [...(live.current?.runs ?? [])]
        .reverse()
        .find(
          (run) =>
            run.status === 'failed' &&
            typeof run.error === 'string' &&
            run.error.trim() === failure.message.trim(),
        )
      liveRunId = match?.id ?? ''
    }
    if (!liveRunId || !(liveRunId in runErrors)) return runErrors
    const rest = { ...runErrors }
    delete rest[liveRunId]
    return rest
  }, [runErrors, live.turnFailure, live.current?.runs])
  // The stored answer for each run, read once per detail update instead of
  // rescanning every message on every streamed token.
  const answersByRun = useMemo(() => {
    const map: Record<string, string> = {}
    for (const message of liveMessages) {
      if (message.role !== 'assistant' || !message.runId || message.text.trim() === '') continue
      map[message.runId] = message.text
    }
    return map
  }, [liveMessages])
  // A settled turn's stored message is the full answer; the deltas are usually
  // the same text. Folding them here keeps the timeline blocks in order without
  // printing the answer twice. Historical runs keep their array references.
  const storedPartsWithAnswer = useMemo(() => {
    const merged: Record<string, TurnPart[]> = {}
    for (const [runId, parts] of Object.entries(storedParts)) {
      const text = answersByRun[runId]
      merged[runId] = text !== undefined ? withStoredAnswer(parts, text) : parts
    }
    return merged
  }, [storedParts, answersByRun])
  // Only visible, non-streaming runs are read by the transcript. A live run's
  // changing parts are therefore not mapped over historical rows at all.
  const referencedRunIds = useMemo(() => {
    const seen = new Set<string>()
    const ids: string[] = []
    for (const message of liveMessages) {
      const runId = message.runId
      if (!runId || streamingRunIds.has(runId) || seen.has(runId)) continue
      seen.add(runId)
      ids.push(runId)
    }
    return ids
  }, [liveMessages, streamingRunIds])
  const partsWithAnswerRef = useRef<Record<string, TurnPart[]> | null>(null)
  const partsWithAnswer = useMemo(() => {
    const overlaid: Record<string, TurnPart[]> = {}
    let hasOverlay = false
    for (const runId of referencedRunIds) {
      const live = liveRunParts[runId]
      const stored = storedParts[runId]
      if (!live || live.length < (stored?.length ?? 0)) continue
      const text = answersByRun[runId]
      const next = text !== undefined ? withStoredAnswer(live, text) : live
      if (next !== storedPartsWithAnswer[runId]) {
        overlaid[runId] = next
        hasOverlay = true
      }
    }
    if (!hasOverlay) {
      partsWithAnswerRef.current = storedPartsWithAnswer
      return storedPartsWithAnswer
    }
    const merged = { ...storedPartsWithAnswer, ...overlaid }
    const previous = partsWithAnswerRef.current
    if (previous && previous !== merged && sameMapEntries(previous, merged)) {
      return previous
    }
    partsWithAnswerRef.current = merged
    return merged
  }, [referencedRunIds, liveRunParts, storedParts, storedPartsWithAnswer, answersByRun])

  /**
   * The transcript, including the rows that have no message of their own.
   *
   * The host writes an assistant message only when the turn produced text, so a
   * turn that was interrupted — or stopped before its first word — has none.
   * Its thinking and tool cards are still in the ledger, but the list below only
   * ever drew a run's parts under an assistant bubble, so an interrupted turn
   * lost everything it had already shown. Those parts get the row they belong
   * to, right after the question that started them.
   */
  const transcript = useMemo(() => {
    const answered = new Set(
      visibleMessages
        .filter((message) => message.role === 'assistant' && message.runId)
        .map((message) => message.runId as string),
    )
    const rows: SessionMessage[] = []
    for (const message of visibleMessages) {
      rows.push(message)
      const runId = message.runId
      if (
        message.role !== 'user' ||
        !runId ||
        answered.has(runId) ||
        // A turn still streaming is drawn by the live bubble; a second copy
        // here would show the same cards twice.
        streamingRunIds.has(runId) ||
        ((partsWithAnswer[runId]?.length ?? 0) === 0 && !persistedRunErrors[runId])
      ) {
        continue
      }
      rows.push({
        id: `${runId}:parts`,
        sessionId: message.sessionId,
        runId,
        role: 'assistant',
        text: '',
        // The list is already in ledger order; the number only has to sort
        // between this question and whatever was said next.
        seq: message.seq + 0.5,
        createdAt: message.createdAt,
        // No answer was written for this turn: the row exists for the cards,
        // and the transcript says why it stops there.
        meta: { noAnswer: true },
      })
    }
    return rows
  }, [visibleMessages, partsWithAnswer, streamingRunIds, persistedRunErrors])

  // Keep an empty tail at the end of the column whose height is exactly the
  // room the newest question needs to reach the top of the viewport. With that
  // padding in place, "follow the bottom" and "pin the new question at the top"
  // are the same scroll position — the answer grows into the space below it,
  // and the older messages stay above, one scroll away. Measured and written
  // directly on the node: sizing it through state would re-render and loop.
  // Declared before the scroll effects below so they see the updated height.
  const lastUserNodeRef = useRef<{ key: string; node: HTMLElement } | null>(null)
  useLayoutEffect(() => {
    const tail = tailRef.current
    if (!tail) return
    if (sample) {
      tail.style.height = '0px'
      return
    }
    const node = threadRef.current
    if (!node) return
    const cacheKey = `${currentId ?? ''}:${lastUser?.id ?? ''}:${lastUserKey}`
    let last =
      lastUserNodeRef.current?.key === cacheKey && lastUserNodeRef.current.node.isConnected
        ? lastUserNodeRef.current.node
        : null
    if (!last) {
      const bubbles = node.querySelectorAll<HTMLElement>('[data-testid="chat-message-user"]')
      last = bubbles[bubbles.length - 1] ?? null
      lastUserNodeRef.current = last ? { key: cacheKey, node: last } : null
    }
    if (!last) {
      tail.style.height = '0px'
      return
    }
    // The scroll position that puts the newest question at the top of the
    // viewport. Deliberately not clamped to what is currently reachable —
    // that shortfall is exactly what the tail exists to make up.
    const targetTop =
      node.scrollTop + last.getBoundingClientRect().top - node.getBoundingClientRect().top
    const height = tailHeightFor(targetTop, node.scrollHeight, node.clientHeight, tail.offsetHeight)
    if (Math.abs(tail.offsetHeight - height) > 1) tail.style.height = `${height}px`
  }, [
    sample,
    currentId,
    lastUser?.id,
    lastUserKey,
    transcript,
    partsWithAnswer,
    live.turnEvents,
    live.running,
    compactingContext,
    showTimeline,
    showUsage,
    railOpen,
    railWidth,
  ])

  // Opening a thread lands on its newest message. This is a placement, not a
  // preference: the reader can scroll up immediately afterwards and keep that
  // position for as long as the turn runs.
  //
  // The messages of a history row arrive a beat after the id changes, so
  // scrolling on the id alone lands on an empty column and leaves the reader at
  // the top of the conversation. Instead the id only *arms* the placement, and
  // the effect below commits it once the transcript in hand belongs to that id.
  const placedIdRef = useRef<string | null>(null)
  useLayoutEffect(() => {
    // A fresh selection — including selecting the already-open conversation
    // from the history list — lands on the newest message again.
    placedIdRef.current = null
    stopPlacement()
  }, [currentId, live.epoch, stopPlacement])

  useLayoutEffect(() => {
    const node = threadRef.current
    if (!node || sample || !currentId) return
    if (placedIdRef.current === currentId) return
    stopPlacement()
    placedIdRef.current = currentId
    liftToken.current += 1
    liftUntilRef.current = 0
    skipFollowRef.current = true
    // Seed the signature from the messages already in the thread, so the next
    // send counts as new (otherwise the first send would look like "first
    // render" and skip the pin-to-top entirely).
    lastUserIdRef.current = lastUserKey
    // Opening a history conversation always lands on its newest message. A
    // remembered reading position used to win here, which left recent history
    // users above the answer they opened the row to read.
    followRef.current = true
    resetReadingAnchor()
    lastReaderGestureRef.current = 0
    lastReaderActivityRef.current = 0
    scrollbarDragRef.current = false
    const bottom = bottomOffset(node)
    writeOwnScroll(node, bottom)
    setScrollAway(false)
    // Images, code blocks and fonts can still grow the column after this
    // frame, and a fresh history detail can arrive after a cached preview. Pin
    // to the real tail on every layout change until the reader scrolls away,
    // touches the thread or opens another conversation.
    let stopped = false
    let observer: ResizeObserver | null = null
    let frame = 0
    let timer = 0
    const settle = () => {
      if (stopped || placedIdRef.current !== currentId || !followRef.current) return
      if (Date.now() < liftUntilRef.current) return
      const again = threadRef.current
      if (!again) return
      const next = bottomOffset(again)
      if (Math.abs(again.scrollTop - next) <= 1) return
      writeOwnScroll(again, next)
    }
    const stop = () => {
      if (stopped) return
      stopped = true
      if (frame) cancelAnimationFrame(frame)
      if (timer) window.clearTimeout(timer)
      observer?.disconnect()
      if (placementObserverRef.current === observer) placementObserverRef.current = null
      if (placementStopRef.current === stop) placementStopRef.current = null
    }
    frame = requestAnimationFrame(settle)
    timer = window.setTimeout(settle, 180)
    if (typeof ResizeObserver === 'function') {
      observer = new ResizeObserver(settle)
      observer.observe(node.querySelector<HTMLElement>('.chat-thread-inner') ?? node)
      placementObserverRef.current = observer
    }
    placementStopRef.current = stop
  }, [currentId, live.epoch, sample, transcript, stopPlacement, resetReadingAnchor, writeOwnScroll, lastUserKey])

  // The rail changes the transcript's width in one frame; put the row the
  // reader was on back under the same offset in the next one. Without this the
  // prose re-wrapped under them and the turn they were reading scrolled away.
  useLayoutEffect(() => {
    if (sample) return
    const anchor = railAnchorRef.current
    if (!anchor) return
    railAnchorRef.current = null
    const node = threadRef.current
    if (!node) return
    // Apply only the layout movement since the pre-click capture, relative to
    // the current scroll position. During an active scroll this queues the
    // delta instead of writing a stale absolute position.
    restoreReadingAnchor(node, true)
    const frame = requestAnimationFrame(() => {
      const again = threadRef.current
      if (!again || followRef.current) return
      restoreReadingAnchor(again, true)
    })
    return () => cancelAnimationFrame(frame)
  }, [railOpen, sample, restoreReadingAnchor])

  // A new turn re-arms follow only when the reader was already at the tail.
  // Starting a background/queued run while they are reading old history must
  // not drag them back to the bottom.
  useEffect(() => {
    if (!live.running) return
    const node = threadRef.current
    // A wheel/touch may have started moving the reader without its scroll
    // event landing yet; never re-arm follow from the stale near-bottom value.
    if (node && !readerIsActive() && isNearBottom(node)) {
      followRef.current = true
      resetReadingAnchor()
      stopPlacement()
    }
    ignoreScrollUntilRef.current = Date.now() + 500
  }, [live.running, stopPlacement, resetReadingAnchor, readerIsActive])

  // Sending puts the message just written at the top of the column. The answer
  // grows into the space below it, and the follow effect then keeps the tail in
  // view — the reader sees what they asked and what it is producing.
  useLayoutEffect(() => {
    if (lastUserKey === lastUserIdRef.current) return
    const firstRender = lastUserIdRef.current === null
    lastUserIdRef.current = lastUserKey
    if (firstRender || !lastUser) return
    const node = threadRef.current
    if (!node) return
    const bubbles = node.querySelectorAll<HTMLElement>('[data-testid="chat-message-user"]')
    const last = bubbles[bubbles.length - 1]
    if (!last) return
    followRef.current = true
    resetReadingAnchor()
    lastReaderGestureRef.current = 0
    lastReaderActivityRef.current = 0
    stopPlacement()
    skipFollowRef.current = true
    // The scroll event from our own placement can arrive after the next turn
    // has already re-armed the follow. Ignore reader-intent events briefly.
    ignoreScrollUntilRef.current = Date.now() + 600
    const target = topOffsetFor(node, last)
    expectedScrollRef.current = target
    // The lift is the one scroll worth watching: the new question travels up
    // into its place, and the answer grows below it. An instant write reads as
    // a flash, which is what "it just jumped" looks like.
    //
    // Driven frame by frame rather than by `behavior: 'smooth'`: the target is
    // re-measured every frame, so the tail spacer resizing (or the streaming
    // placeholder appearing) retargets the motion instead of clamping
    // `scrollTop` under it — which is the snap this is here to remove.
    const reduced =
      typeof window.matchMedia === 'function' &&
      window.matchMedia('(prefers-reduced-motion: reduce)').matches
    if (reduced || typeof window.requestAnimationFrame !== 'function') {
      writeOwnScroll(node, target)
    } else {
      const from = node.scrollTop
      const started = performance.now()
      const duration = 320
      const token = ++liftToken.current
      liftUntilRef.current = started + duration + 60
      const step = (now: number) => {
        const thread = threadRef.current
        if (!thread || !followRef.current || liftToken.current !== token) return
        const bubbles = thread.querySelectorAll<HTMLElement>('[data-testid="chat-message-user"]')
        const bubble = bubbles[bubbles.length - 1]
        if (!bubble) return
        const next = topOffsetFor(thread, bubble)
        const progress = Math.min(1, (now - started) / duration)
        // Ease out: quick off the mark, settling into place.
        const eased = 1 - Math.pow(1 - progress, 3)
        const value = from + (next - from) * eased
        expectedScrollRef.current = value
        lastScrollTopRef.current = value
        thread.scrollTop = value
        if (progress < 1) window.requestAnimationFrame(step)
      }
      window.requestAnimationFrame(step)
    }
    if (lastUser) {
      setFreshId(lastUser.id)
      if (freshTimer.current) window.clearTimeout(freshTimer.current)
      freshTimer.current = window.setTimeout(() => setFreshId(null), 420)
    }
  }, [lastUserKey])

  useEffect(
    () => () => {
      if (freshTimer.current) window.clearTimeout(freshTimer.current)
      clearDeferredRestore()
      stopPlacement()
    },
    [clearDeferredRestore, stopPlacement],
  )

  // A delta, a tool card or a rail update can each change the height. Only a
  // running turn we are still following moves, and unrelated page renders
  // (selection menu, focus ring, disclosure toggles) do not re-measure.
  useLayoutEffect(() => {
    if (sample || !live.running || !followRef.current) return
    if (skipFollowRef.current) {
      skipFollowRef.current = false
      return
    }
    // Never pin the tail under an active reader gesture or momentum scroll.
    if (readerIsActive()) return
    if (Date.now() < liftUntilRef.current) return
    const node = threadRef.current
    if (!node) return
    const bottom = bottomOffset(node)
    if (Math.abs(node.scrollTop - bottom) <= 2) return
    writeOwnScroll(node, bottom)
  }, [
    sample,
    live.running,
    live.turnEvents,
    transcript,
    partsWithAnswer,
    railOpen,
    railWidth,
    showTimeline,
    showUsage,
    readerIsActive,
    writeOwnScroll,
  ])

  // A turn ending swaps the streaming timeline for the stored message. When
  // the replacement is shorter — always the case after a stop, where the
  // partial answer is far smaller than the tool cards above it — the browser
  // clamps `scrollTop` and the reader lands at the top of the conversation,
  // which is the last place they asked for. If they were following the tail,
  // stay on it.
  const wasRunningRef = useRef(false)
  useLayoutEffect(() => {
    const ended = wasRunningRef.current && !live.running
    wasRunningRef.current = live.running
    if (!ended || sample || !followRef.current) return
    const node = threadRef.current
    if (!node) return
    // A fast turn can finish while the send-lift animation is still running;
    // that animation aims at the old question at the top, so stop it before
    // pinning the settled tail or it would drag the page upward.
    liftToken.current += 1
    liftUntilRef.current = 0
    // Same reason as focus: a reader holding a selection in the turn loses the
    // words they had marked, because the box scrolls under them.
    if (selectionInActivity(node)) return
    if (readerIsActive()) return
    stopPlacement()
    resetReadingAnchor()
    const bottom = bottomOffset(node)
    writeOwnScroll(node, bottom)
    // The final message and its images can lay out one frame later.
    requestAnimationFrame(() => {
      const again = threadRef.current
      if (again && followRef.current) writeOwnScroll(again, bottomOffset(again))
    })
  }, [live.running, sample, writeOwnScroll, stopPlacement, resetReadingAnchor, readerIsActive])

  // Compaction rewrites the transcript above the reader. The divider that says
  // so lands at the very end, after the answer that was already on screen — the
  // "newest question at the top" placement leaves it below the fold, so the
  // reader saw a rewritten conversation and no sign of the command. Follow the
  // real tail here, not that placement.
  const lastVisibleId = visibleMessages[visibleMessages.length - 1]?.id ?? ''
  useLayoutEffect(() => {
    if (sample || !compactSettled) return
    const node = threadRef.current
    if (!node) return
    // The reader scrolled up to history while compaction ran: do not yank them
    // to the end merely because the divider arrived.
    if (!followRef.current) return
    stopPlacement()
    resetReadingAnchor()
    // Bring the divider itself into view rather than computing an offset: the
    // column above it is full of tool cards and images that settle over the
    // next few frames, and any offset measured before they do leaves the note
    // off screen — which is indistinguishable from "the command did nothing".
    const reveal = () => {
      const note = threadRef.current?.querySelector<HTMLElement>(
        '[data-testid="chat-message-compact-done"], [data-testid="chat-message-compact-skipped"]',
      )
      note?.scrollIntoView?.({ block: 'center' })
    }
    reveal()
    const frame = requestAnimationFrame(reveal)
    const timer = window.setTimeout(reveal, 200)
    return () => {
      cancelAnimationFrame(frame)
      window.clearTimeout(timer)
    }
  }, [compactSettled, lastVisibleId, sample, stopPlacement, resetReadingAnchor])

  // While the reader is away from the tail, content that lays out after the
  // commit (ledger events, parts, a collapsed group, an image) must not move
  // the row under their eye. The previous commit captured that row; restore it
  // after this commit, then remember the new geometry. Nothing here runs while
  // following or during a pending wheel/touch gesture.
  useLayoutEffect(() => {
    if (sample) return
    const node = threadRef.current
    if (!node) return
    if (followRef.current) {
      resetReadingAnchor()
      return
    }
    restoreReadingAnchor(node)
  }, [
    sample,
    currentId,
    transcript,
    partsWithAnswer,
    live.running,
    railOpen,
    railWidth,
    liveDisclosure,
    compactingContext,
    showUsage,
    showTimeline,
    restoreReadingAnchor,
    resetReadingAnchor,
  ])

  // Same protection for layout that changes without a React render: a late
  // image/code block loading, a font settling, or the rail widening the column.
  useEffect(() => {
    if (sample || !currentId) return
    const node = threadRef.current
    if (!node || typeof ResizeObserver === 'undefined') return
    const check = () => {
      const thread = threadRef.current
      if (!thread) return
      restoreReadingAnchor(thread)
    }
    const observer = new ResizeObserver(check)
    observer.observe(node)
    const inner = node.querySelector<HTMLElement>('.chat-thread-inner')
    if (inner) observer.observe(inner)
    return () => observer.disconnect()
  }, [sample, currentId, live.status, restoreReadingAnchor])

  // A pointer released outside the transcript still ends a scrollbar drag.
  useEffect(() => {
    const endDrag = () => {
      scrollbarDragRef.current = false
      if (Math.abs(pendingLayoutDeltaRef.current) > 0.5) scheduleDeferredRestore()
    }
    window.addEventListener('pointerup', endDrag)
    window.addEventListener('pointercancel', endDrag)
    return () => {
      window.removeEventListener('pointerup', endDrag)
      window.removeEventListener('pointercancel', endDrag)
    }
  }, [scheduleDeferredRestore])

  const onThreadScroll = (event: React.UIEvent<HTMLDivElement>) => {
    const node = threadRef.current ?? event.currentTarget
    if (!node) return
    const top = node.scrollTop
    const previousTop = lastScrollTopRef.current
    lastScrollTopRef.current = top
    const nearBottom = isNearBottom(node)
    setScrollAway(!nearBottom)
    const now = Date.now()
    const readerGesture =
      lastReaderGestureRef.current > 0 &&
      now - lastReaderGestureRef.current < 1200
    // The gesture's scroll has arrived; the activity timestamp (not this
    // pre-scroll marker) keeps the restore window open for momentum.
    lastReaderGestureRef.current = 0
    const ours = isOurScroll(node, expectedScrollRef.current)
    if (!ours) markReaderActivity(now)
    const intent = scrollIntent({
      ours,
      previousTop,
      top,
      nearBottom,
      follow: followRef.current,
      duringLift: now < liftUntilRef.current,
      duringIgnore: now < ignoreScrollUntilRef.current,
      readerGesture,
      scrollbarDrag: scrollbarDragRef.current,
    })
    if (intent.ours) {
      expectedScrollRef.current = null
      if (!followRef.current) rememberReadingAnchor(node)
      return
    }
    // A stale expected write must not classify a later reader scroll as ours.
    expectedScrollRef.current = null
    if (intent.nextFollow === null) {
      if (!followRef.current) rememberReadingAnchor(node)
      return
    }
    if (!intent.nextFollow) {
      followRef.current = false
      stopPlacement()
      rememberReadingAnchor(node)
      return
    }
    followRef.current = true
    resetReadingAnchor()
  }

  // A wheel or touch is intent even before the scroll event arrives; on a
  // trackpad the scroll event can lag a whole frame behind the first delta.
  // Any reader gesture also stops the initial placement observer from pinning
  // the tail after they have taken over scrolling. Do not capture an anchor
  // here: the browser has not applied this wheel's default scroll yet, so the
  // position read now is the pre-scroll one. The scroll handler records the
  // anchor once the movement actually lands.
  const onThreadWheel = (event: React.WheelEvent<HTMLDivElement>) => {
    if (event.deltaY === 0) return
    const node = event.currentTarget
    const now = Date.now()
    lastReaderGestureRef.current = now
    markReaderActivity(now)
    stopPlacement()
    if (event.deltaY < 0) {
      followRef.current = false
    } else if (isNearBottom(node)) {
      followRef.current = true
      resetReadingAnchor()
    }
  }
  const touchAt = useRef<number | null>(null)
  const onThreadTouchStart = (event: React.TouchEvent<HTMLDivElement>) => {
    touchAt.current = event.touches[0]?.clientY ?? null
    const now = Date.now()
    lastReaderGestureRef.current = now
    markReaderActivity(now)
    stopPlacement()
  }
  const onThreadTouchMove = (event: React.TouchEvent<HTMLDivElement>) => {
    const next = event.touches[0]?.clientY
    if (next === undefined || touchAt.current === null) return
    const now = Date.now()
    lastReaderGestureRef.current = now
    markReaderActivity(now)
    if (next > touchAt.current) {
      followRef.current = false
    } else if (isNearBottom(event.currentTarget)) {
      followRef.current = true
      resetReadingAnchor()
    }
    touchAt.current = next
  }
  const onThreadPointerDown = (event: React.PointerEvent<HTMLDivElement>) => {
    stopPlacement()
    if (event.target === event.currentTarget) {
      // The empty strip of the scroller is its scrollbar/empty area: dragging
      // it is reader control, not a placement settle. Stop following now so a
      // streaming render cannot pin the tail before the first scroll event.
      const now = Date.now()
      lastReaderGestureRef.current = now
      markReaderActivity(now)
      scrollbarDragRef.current = true
      followRef.current = false
    }
  }
  const endThreadPointer = () => {
    scrollbarDragRef.current = false
    if (Math.abs(pendingLayoutDeltaRef.current) > 0.5) scheduleDeferredRestore()
  }
  const onThreadKeyDown = (event: React.KeyboardEvent<HTMLDivElement>) => {
    const target = event.target as HTMLElement | null
    if (target?.closest?.('input, textarea, select, [contenteditable="true"]')) return
    const key = event.key
    if (key === 'ArrowUp' || key === 'PageUp' || key === 'Home') {
      const now = Date.now()
      lastReaderGestureRef.current = now
      markReaderActivity(now)
      followRef.current = false
      stopPlacement()
      return
    }
    if (key === 'ArrowDown' || key === 'PageDown' || key === 'End') {
      const now = Date.now()
      lastReaderGestureRef.current = now
      markReaderActivity(now)
      stopPlacement()
    }
  }

  // A growing composer takes room away from the transcript. A reader who is
  // following the bottom should keep the newest line in view while the box
  // animates; without this the last line slides behind the input mid-sentence.
  const followComposerGrow = useCallback(() => {
    if (sample || !followRef.current) return
    // Roughly the length of the height transition: the box moves every frame,
    // so the scroll has to move with it rather than jump once at the end.
    const until = performance.now() + 220
    const step = () => {
      const node = threadRef.current
      if (!node || !followRef.current) return
      writeOwnScroll(node, bottomOffset(node))
      if (performance.now() < until) requestAnimationFrame(step)
    }
    requestAnimationFrame(step)
  }, [sample, writeOwnScroll])

  /** Return to the live tail and resume following it. */
  const jumpToBottom = useCallback(() => {
    const node = threadRef.current
    if (!node) return
    stopPlacement()
    followRef.current = true
    resetReadingAnchor()
    lastReaderGestureRef.current = 0
    lastReaderActivityRef.current = 0
    scrollbarDragRef.current = false
    writeOwnScroll(node, bottomOffset(node))
    setScrollAway(false)
  }, [resetReadingAnchor, stopPlacement, writeOwnScroll])
  // The minimap writes the transcript's scrollTop directly (it lives outside
  // the scroller's React subtree). Tell the page before that write so the
  // reader's gesture is not mistaken for an asynchronous layout change.
  const onMinimapScroll = useCallback(
    (delta: number) => {
      const now = Date.now()
      lastReaderGestureRef.current = now
      markReaderActivity(now)
      stopPlacement()
      if (delta < 0) {
        followRef.current = false
      } else {
        const node = threadRef.current
        if (node && isNearBottom(node)) {
          followRef.current = true
          resetReadingAnchor()
        }
      }
    },
    [markReaderActivity, resetReadingAnchor, stopPlacement],
  )
  const onMinimapJump = useCallback(() => {
    const now = Date.now()
    lastReaderGestureRef.current = now
    markReaderActivity(now)
    stopPlacement()
    followRef.current = false
    resetReadingAnchor()
  }, [markReaderActivity, resetReadingAnchor, stopPlacement])
  // The runtime the next turn will run on. pi delegates only through its
  // `subagent` extension, so this is also the condition for the install notice.
  const activeRuntime = liveSession?.runtimeId ?? live.model?.runtimeId ?? ''

  // One check per runtime selection, not per render: the answer is a filesystem
  // fact and the host command reads it fresh anyway. A failure (plain browser,
  // jsdom) hides the notice instead of showing a broken one.
  const [subagent, setSubagent] = useState<PiSubagentStatus | null>(null)
  const [subagentBusy, setSubagentBusy] = useState(false)
  useEffect(() => {
    if (sample || activeRuntime !== 'pi') {
      setSubagent(null)
      return
    }
    let cancelled = false
    piSubagentStatus()
      .then((next) => {
        if (!cancelled) setSubagent(next)
      })
      .catch(() => {
        if (!cancelled) setSubagent(null)
      })
    return () => {
      cancelled = true
    }
  }, [sample, activeRuntime])

  const installSubagent = () => {
    if (subagentBusy) return
    setSubagentBusy(true)
    void installPiSubagent()
      .then((report) => {
        setSubagent(report.status)
        setNotice(t('chat.subagent.installed', { count: report.status.agents }))
      })
      .catch((cause) => {
        setNotice(t('chat.subagent.installFailed', { message: describeSessionError(cause) }))
      })
      .finally(() => setSubagentBusy(false))
  }
  /**
   * The run whose process rows last held the keyboard's focus.
   *
   * A settled turn is drawn by another component than the live one, so the node
   * that had focus is unmounted and focus falls to the body. Remembering the
   * row is what lets the settled transcript hand it back instead of sending a
   * keyboard reader to the top of the page.
   */
  const activityFocus = useRef<{ run: string; key: string; step: boolean } | null>(null)

  const rememberActivityFocus = (event: React.FocusEvent<HTMLDivElement>) => {
    const target = event.target as HTMLElement | null
    // Only the streaming bubble: a row of a settled turn is not going away.
    if (!target?.closest?.('[data-testid="chat-message-streaming"]')) return
    const row = target.closest<HTMLElement>('[data-activity-key]')
    if (!row) return
    // The run id from the turn's own events: `current.runs` is the ledger as it
    // stood before this prompt, and a first turn in a new session is not in it.
    const events = live.turnEvents
    const run = events[events.length - 1]?.runId ?? ''
    if (!run) return
    activityFocus.current = {
      run,
      key: row.dataset.activityKey ?? '',
      step: row.classList.contains('chat-activity-step'),
    }
  }

  useLayoutEffect(() => {
    const remembered = activityFocus.current
    if (!remembered || sample || live.running) return
    const thread = threadRef.current
    if (!thread) return
    // The stored turn lands a beat after the ledger stops moving; until it is
    // on screen there is nowhere to put focus, so the next render tries again.
    if (!thread.querySelector(`[data-run="${remembered.run}"]`)) return
    // One attempt per turn: a refusal below is the reader's own choice, not a
    // layout that has not happened yet.
    activityFocus.current = null
    restoreActivityFocus(thread, remembered.run, remembered.key, remembered.step)
  }, [live.running, partsWithAnswer, sample])

  // The turn in flight: its events are already only this turn's, so one flat
  // pass gives the thinking/tool stack the transcript should show. Notices the
  // settled turns above already printed are skipped here too.
  // What each turn wrote, so the file list can sit under its own answer.
  const filesByRun = useMemo(() => {
    const map: Record<string, { path: string; relative: string; bytes: number }[]> = {}
    for (const file of live.rail?.artifacts ?? []) {
      ;(map[file.runId] ??= []).push({ path: file.path, relative: file.relative, bytes: file.bytes })
    }
    return map
  }, [live.rail])
  const liveParts = useMemo(
    () => buildTurnParts(live.turnEvents, undefined, new Set(shownNotices)),
    [live.turnEvents, shownNotices],
  )

  // Which agents this conversation has delegated to. The rail holds the stored
  // list; the live turn is fresher for one that is still talking, so the two are
  // merged by the runtime's own id.
  const liveAgents = useMemo(
    () =>
      liveParts
        .filter((part): part is Extract<TurnPart, { kind: 'agent' }> => part.kind === 'agent')
        .map((part) => part.agent),
    [liveParts],
  )
  const subAgents = useMemo(
    () => mergeSubAgents(live.rail?.subagents, liveAgents),
    [live.rail, liveAgents],
  )
  const visibleAgents = useMemo(
    () => subAgents.filter((agent) => !archivedAgents.includes(agent.id)),
    [subAgents, archivedAgents],
  )
  // The panel opens for any agent a row points at, including an archived one:
  // archiving hides a row from the list, it does not delete the transcript.
  const activeAgent = subAgents.find((agent) => agent.id === subAgentActive) ?? null
  const activeAgentNativeRun = activeAgent
    ? matchNativeRun(activeAgent, nativeSubagents.runs)
    : null
  const nativePanelProps = {
    nativeRuns: nativeSubagents.runs,
    nativeBusy: nativeSubagents.busy,
    nativeError: nativeSubagents.error,
    nativeReceipt: nativeSubagents.receipt,
    onNativeReattach: (runId: string) => {
      void nativeSubagents.reattach(runId)
    },
    onNativeControl: (
      runId: string,
      action: 'stop' | 'interrupt' | 'resume' | 'steer',
      input?: { mode?: string; message?: string; targetIndex?: number; childId?: string },
    ) => {
      void nativeSubagents.control(runId, action, input)
    },
  }

  // Archive is a view decision, kept per conversation: hiding a finished child
  // must survive a reload without touching the ledger.
  useEffect(() => {
    if (!currentId) {
      setArchivedAgents([])
      return
    }
    try {
      const raw = window.localStorage.getItem(`anvil.chat.subagents.archived.${currentId}`)
      setArchivedAgents(raw ? (JSON.parse(raw) as string[]) : [])
    } catch {
      setArchivedAgents([])
    }
  }, [currentId])

  // Background workers outlive the turn that started them; read the host's
  // running snapshot and follow its change events so they show above the
  // composer while they run.
  useEffect(() => {
    if (sample || !currentId) {
      setWorkers([])
      return
    }
    // The previous conversation's worker rows must not be mistaken for this
    // session's while the fresh overview read is in flight.
    setWorkers([])
    let disposed = false
    let unlisten: (() => void) | null = null
    const apply = (rows: unknown) => {
      if (!Array.isArray(rows)) return
      setWorkers(
        rows.filter(
          (worker): worker is WorkerInfo =>
            Boolean(worker) &&
            typeof worker === 'object' &&
            typeof (worker as WorkerInfo).id === 'string' &&
            (worker as WorkerInfo).sessionId === currentId,
        ),
      )
    }
    const refresh = () => {
      void workerOverview(currentId)
        .then((rows) => {
          if (!disposed) apply(rows)
        })
        .catch(() => undefined)
    }
    void listenHost<WorkersPayload>(WORKERS_EVENT, (payload) => {
      if (!disposed) apply(payload?.workers)
    })
      .then((cleanup) => {
        if (disposed) cleanup()
        else unlisten = cleanup
      })
      .catch(() => undefined)
    refresh()
    const timer = window.setInterval(refresh, 1500)
    return () => {
      disposed = true
      unlisten?.()
      window.clearInterval(timer)
    }
  }, [sample, currentId])

  // Sub-agents and background workers can keep running after the main turn has
  // ended and the session is idle. Give their conversation the same history-row
  // spinner through the separate visual activity hint, never through
  // `runningId` (which gates queued-turn draining).
  const runningSubAgent = subAgents.some((agent) => isRunningStatus(agent.status))
  const runningWorker = workers.some((worker) => worker.status === 'running')
  const setActivityId = history.setActivityId
  // Leaving this conversation (or the chat page) drops the old id first, so a
  // spinner cannot stick to the row the reader moved away from.
  useEffect(() => {
    if (sample) return
    return () => setActivityId(null)
  }, [sample, currentId, setActivityId])
  useEffect(() => {
    if (sample) return
    setActivityId(currentId && (runningSubAgent || runningWorker) ? currentId : null)
  }, [sample, currentId, runningSubAgent, runningWorker, setActivityId])

  const archiveSubAgent = (id: string) => {
    setArchivedAgents((previous) => {
      const next = previous.includes(id) ? previous : [...previous, id]
      try {
        if (currentId) {
          window.localStorage.setItem(
            `anvil.chat.subagents.archived.${currentId}`,
            JSON.stringify(next),
          )
        }
      } catch {
        // A locked-down webview keeps the row; nothing else breaks.
      }
      return next
    })
    setSubAgentActive((open) => (open === id ? null : open))
    showNotice(t('chat.subagent.panel.archived'))
  }

  const archiveCompletedSubAgents = (ids: string[]) => {
    if (ids.length === 0) return
    const result = applyArchiveCompletedSubAgents({
      archived: archivedAgents,
      ids,
      activeId: subAgentActive,
      conversationId: currentId,
      notify: showNotice,
      message: t('chat.subagent.panel.archivedCompleted', { count: ids.length }),
    })
    setArchivedAgents(result.archived)
    setSubAgentActive(result.activeId)
  }

  const openSubAgent = (id: string) => {
    setSubAgentActive(id)
    setSubAgentOpen(false)
  }

  // ---- queued messages ----------------------------------------------------
  const dropQueueItem = (id: string) => {
    if (sample) setSampleQueue((previous) => previous.filter((entry) => entry.id !== id))
    else if (currentId) history.dropQueued(currentId, id)
  }

  const enqueue = useCallback((text: string, context: ContextRef[]) => {
    const prompt = text.trim()
    if (!prompt) return
    const item: QueuedTurn = {
      id: `q-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`,
      text: prompt,
      refs: context,
      permission,
      thinking,
      createdAt: Date.now(),
    }
    if (sample) setSampleQueue((previous) => [...previous, item])
    else if (currentId) history.enqueueQueued(currentId, item)
    // A compaction queue is silent: the message stays above the field, and
    // the transcript's compaction card already says what is happening.
    if (!compactingContext) showNotice(t('chat.queue.queued'))
  }, [sample, currentId, permission, thinking, compactingContext, history.enqueueQueued, showNotice, t])

  const steerQueued = (id: string) => {
    const item = queue.find((entry) => entry.id === id)
    if (!item) return
    void live.steer(item.text, item.refs).then((accepted) => {
      if (!accepted) {
        showNotice(t('chat.queue.steerFailed'))
        return
      }
      dropQueueItem(id)
      showNotice(t('chat.queue.steered'))
    })
  }

  const editQueued = (id: string) => {
    const item = queue.find((entry) => entry.id === id)
    if (!item) return
    dropQueueItem(id)
    setDraftRequest({ id: Date.now(), text: item.text, refs: item.refs })
    showNotice(t('chat.queue.editing'))
  }

  const dropQueued = (id: string) => {
    dropQueueItem(id)
  }

  // Dragging a queued row moves it in the send order; the head goes out first
  // when the turn ends, so this is how the reader chooses what goes next.
  const moveQueued = (from: string, to: string) => {
    if (sample) {
      setSampleQueue((previous) => {
        const start = previous.findIndex((entry) => entry.id === from)
        const target = previous.findIndex((entry) => entry.id === to)
        if (start < 0 || target < 0 || start === target) return previous
        const next = [...previous]
        const [moved] = next.splice(start, 1)
        next.splice(target, 0, moved)
        return next
      })
      return
    }
    if (currentId) history.moveQueued(currentId, from, to)
  }

  // A different conversation has its own agents; queued messages stay with
  // their own conversation and the provider drains them when it is idle again.
  useEffect(() => {
    setSubAgentActive(null)
    setSubAgentOpen(false)
  }, [currentId])

  const stopLive = useCallback(() => {
    void live.abort().then((stopped) => {
      setNotice(stopped ? t('chat.live.stopped') : t('chat.live.nothingRunning'))
    })
  }, [live.abort, t])

  const openHistorySession = (id: string) => {
    history.open(id)
    setHistoryOpen(false)
  }

  /** Put the picker (and its agent chip) back on the model a conversation is bound to. */
  const restoreBoundPicker = useCallback((shown: SessionSummary) => {
    const now = liveRef.current
    const boundModelId = committedModels.current.get(shown.id) ?? shown.model
    const bound = now.models.find(
      (item) => item.runtimeId === shown.runtimeId && item.modelId === boundModelId,
    )
    if (bound) now.chooseModel(bound)
    const boundAgent = shown.agentId
      ? now.agents.find((agent) => agent.slug === shown.agentId)
      : undefined
    setPickedAgent(boundAgent?.id ?? '')
  }, [])

  // Saving a pick retargets one conversation: the next turn is spawned with
  // the new model, but the transcript, id and native session stay put. Saves
  // for one session run in pick order, and a newer pick supersedes an older
  // switch's UI. Resolves once the save settled, so a queued pick can be
  // awaited before the next turn starts.
  const applyModelSwitch = useCallback(
    (sessionId: string, choice: ModelChoice): Promise<void> => {
      const seq = (modelSwitchSeq.current.get(sessionId) ?? 0) + 1
      modelSwitchSeq.current.set(sessionId, seq)
      const run = async () => {
        // A newer click while this one waited supersedes it entirely.
        if (modelSwitchSeq.current.get(sessionId) !== seq) return
        let failure: unknown = null
        try {
          await setSessionModel(sessionId, choice.modelId)
        } catch (cause) {
          failure = cause
        }
        const latest = modelSwitchSeq.current.get(sessionId) === seq
        if (failure) {
          if (!latest) return
          const shown = liveRef.current.current?.session
          if (!shown || shown.id !== sessionId) return
          restoreBoundPicker(shown)
          showToast(
            t('chat.live.modelChangedFailed', {
              message: failure instanceof Error ? failure.message : String(failure),
            }),
          )
          return
        }
        committedModels.current.set(sessionId, choice.modelId)
        // The host accepted the new binding. Update the view/cache now so the
        // gauge uses the new model's window immediately, then take one bounded
        // reading for the new model; stale readings are dropped by identity.
        liveRef.current.applySessionModel(sessionId, choice.modelId)
        if (!latest) return
        const now = liveRef.current
        if (now.current?.session.id !== sessionId) return
        showToast(t('chat.live.modelChanged'))
        void now.refresh()
        void now.refreshContext(sessionId, choice.modelId)
      }
      const previous = modelSwitchChains.current.get(sessionId) ?? Promise.resolve()
      const tail = previous.then(run).catch(() => undefined)
      modelSwitchChains.current.set(sessionId, tail)
      void tail.then(() => {
        if (modelSwitchChains.current.get(sessionId) === tail) {
          modelSwitchChains.current.delete(sessionId)
        }
      })
      return tail
    },
    [restoreBoundPicker, showToast, t],
  )

  /**
   * Save the pick a running turn could not take, now that the turn is over.
   *
   * The end of the turn and the next turn starting can race: a send or the
   * queued-message drain asks for the same save, whichever gets there first
   * runs it and the other waits on that one promise, so the pick is saved
   * exactly once and before any `session_send`.
   */
  const flushModelSwitch = useCallback(
    (sessionId: string): Promise<void> => {
      const saving = modelSwitchApply.current
      if (saving && saving.sessionId === sessionId) return saving.promise
      const pending = pendingModelSwitch.current
      if (!pending || pending.sessionId !== sessionId) return Promise.resolve()
      // The reader has opened or started another conversation since the pick:
      // it belongs to the one they left. The epoch effect below drops it.
      if (pending.epoch !== liveRef.current.epoch) return Promise.resolve()
      pendingModelSwitch.current = null
      const promise = applyModelSwitch(pending.sessionId, pending.choice)
      modelSwitchApply.current = { sessionId, promise }
      void promise.finally(() => {
        if (modelSwitchApply.current?.promise === promise) modelSwitchApply.current = null
      })
      return promise
    },
    [applyModelSwitch],
  )

  // The queue drains a message as soon as the ledger looks idle, which can be
  // before a waiting pick is saved; the drain asks this page to save it first.
  useEffect(() => {
    registerPendingModelSwitch(flushModelSwitch)
    return () => registerPendingModelSwitch(null)
  }, [flushModelSwitch])

  // A waiting pick belongs to the conversation it was chosen in: opening
  // another conversation or starting a new one drops it, and the picker goes
  // back to the model the conversation is bound to instead of resting on an
  // unbound pick.
  useEffect(() => {
    const dropped = pendingModelSwitch.current
    if (!dropped) return
    pendingModelSwitch.current = null
    const shown = liveRef.current.current?.session
    if (!shown || shown.id !== dropped.sessionId) return
    restoreBoundPicker(shown)
  }, [live.epoch, restoreBoundPicker])

  // A conversation change also drops a waiting pick for the conversation that
  // is no longer on screen.
  useEffect(() => {
    if (pendingModelSwitch.current && pendingModelSwitch.current.sessionId !== currentId) {
      pendingModelSwitch.current = null
    }
  }, [currentId])

  // The turn that kept the pick from saving is over: save it now, exactly once.
  useEffect(() => {
    if (sample || live.running || !currentId) return
    void flushModelSwitch(currentId)
  }, [sample, live.running, currentId, flushModelSwitch])

  const sendLive = useCallback((text: string, context: ContextRef[]) => {
    // `send` resolves with the failure message (when there is one) instead of
    // rejecting, so a failed turn never becomes an unhandled rejection.
    const start = () => {
      void liveRef.current.send(text, context).then((failure) => {
        if (failure) setNotice(t('chat.live.failed', { message: failure }))
        // The ledger gained a session and a turn: the sidebar list is stale until
        // it re-reads, and a list that lags a send looks like lost history.
        void history.refresh()
      })
    }
    const sessionId = liveRef.current.current?.session.id
    if (!sessionId) {
      start()
      return
    }
    // A pick that waited for the last turn to end is saved first: the next
    // message has to run on the model the reader chose, never the old one.
    void flushModelSwitch(sessionId).then(start)
  }, [flushModelSwitch, history.refresh, t])

  // The picker now retargets the open conversation: the next turn is spawned
  // with the new model, but the transcript, id and native session stay put.
  // A running turn is left alone — its model was decided when it started — and
  // the pick waits for that turn to end instead of being dropped silently.
  const chooseModel = useCallback(
    (choice: ModelChoice) => {
      const currentLive = liveRef.current
      const session = currentLive.current?.session
      currentLive.chooseModel(choice)
      if (!session || choice.runtimeId !== session.runtimeId) return
      if (currentLive.running) {
        const boundModelId = committedModels.current.get(session.id) ?? session.model
        if (choice.modelId === boundModelId) {
          // The pick is the model the running turn already runs: asks for nothing.
          if (pendingModelSwitch.current?.sessionId === session.id) pendingModelSwitch.current = null
          return
        }
        // The host refuses to rebind a session with a run in flight. Remember
        // the pick instead of losing it: the picker shows it now, and the save
        // lands when the turn ends, before the next message can start.
        pendingModelSwitch.current = {
          sessionId: session.id,
          choice,
          epoch: currentLive.epoch,
        }
        showToast(t('chat.live.modelQueued'))
        return
      }
      void applyModelSwitch(session.id, choice)
    },
    [applyModelSwitch, showToast, t],
  )

  // The chip's remove button belongs to the blank page, where the workspace is
  // still a pending choice: dropping it only forgets that choice. A
  // conversation's grouping is changed from its row in the history panel.
  const detachProject = useCallback(() => {
    workspace.detach()
    showToast(t('chat.composer.project.detached'))
  }, [workspace.detach, showToast, t])

  const renameHistorySession = (id: string, title: string) => {
    void history.rename(id, title)
  }
  const deleteHistorySession = (id: string) => {
    void history.remove(id)
  }

  const forkHistorySession = (id: string) => {
    void history.fork(id).then((branch) => {
      if (branch) setNotice(t('chat.live.forked'))
    })
  }

  const compactHistorySession = (id: string) => {
    const liveHere = liveSession?.id === id
    if (liveHere) setCompactingContext(true)
    history.setCompacting(id, true)
    void history
      .compact(id, COMPACT_KEEP_LAST)
      .then(() => {
        // A row in the history list can be the conversation that is open. The
        // page's transcript is its own copy, and it is the copy the reader is
        // watching: re-read it, or the marker on the host stays invisible here.
        if (liveSession?.id === id) void live.refresh()
        showToast(t('chat.live.compacted'))
      })
      .finally(() => {
        history.setCompacting(id, false)
        if (liveHere) setCompactingContext(false)
      })
  }

  // The context ring compacts the *open* session, not a history row. It is
  // offered only when pi is idle and there is a ledger to compress; while a
  // turn runs the ring stays a read-only gauge.
  const compactLiveContext = useCallback((instructions?: string) => {
    if (!liveSession || compactingContext) return
    if (live.running) {
      showToast(t('chat.compact.busy'))
      return
    }
    setCompactingContext(true)
    history.setCompacting(liveSession.id, true)
    void live
      .compact(liveSession.id, COMPACT_KEEP_LAST, instructions)
      .then((report) => {
        if (!report) {
          // The divider is the only feedback while this runs, and it goes away
          // with the placeholder. A silent failure is what made the control
          // look dead, so this one is painted, not whispered to a live region.
          showToast(t('chat.compact.failed'))
          return
        }
        // pi answers "nothing to compact" for a session that is still small or
        // was just compacted. That is not a failure, and claiming "compacted"
        // would be a lie: the stored divider says which of the two happened.
        showToast(report.skipped ? t('chat.compact.skipped') : t('chat.live.compacted'))
        // The compaction appended a marker to this conversation's ledger, so
        // the row's preview is now stale. Re-read both: the gauge and the list
        // above it.
        void refreshHistory()
        return live.refreshContext(liveSession.id, liveSession.model)
      })
      .finally(() => {
        history.setCompacting(liveSession.id, false)
        setCompactingContext(false)
      })
  }, [
    liveSession,
    compactingContext,
    live.running,
    live.compact,
    history.setCompacting,
    showToast,
    refreshHistory,
    live.refreshContext,
    t,
  ])

  const openDialog = useCallback((kind: ChatDialogKind, trigger?: HTMLElement | null) => {
    dialogTrigger.current = trigger ?? null
    setDialog(kind)
  }, [])
  const closeDialog = useCallback(() => {
    setDialog(null)
    const trigger = dialogTrigger.current
    window.setTimeout(() => trigger?.focus(), 0)
  }, [])

  const openRail = useCallback((tab: RailTab) => {
    setRailTab(tab)
    setRailOpen(true)
  }, [])

  const composerLive = useMemo<LiveComposer | null>(() => {
    if (!liveReady) return null
    return {
      models: live.models,
      model: live.model,
      agents: live.agents,
      onModel: chooseModel,
      onSend: sendLive,
      onQueue: enqueue,
      onStop: stopLive,
      onSync: live.syncModels,
      syncing: live.syncing,
      running: live.running,
      compacting: compactingContext,
    }
  }, [
    liveReady,
    live.models,
    live.model,
    live.agents,
    chooseModel,
    sendLive,
    enqueue,
    stopLive,
    live.syncModels,
    live.syncing,
    live.running,
    compactingContext,
  ])
  const composerSkills = catalog.snapshot?.skills ?? EMPTY_SKILLS
  const onComposerTrust = useCallback(() => {
    // Focus goes back to the permission select, not to whatever was last
    // clicked: the dialog is reachable from that control only.
    dialogTrigger.current = document.querySelector<HTMLElement>(
      '[data-testid="chat-permission-select"]',
    )
    setDialog('trust')
  }, [])
  const onComposerProject = useCallback(
    (trigger: HTMLElement) => openDialog('project', trigger),
    [openDialog],
  )
  const onComposerHandoffDone = useCallback(() => setHandoff(null), [])
  const onComposerAutoSend = useCallback(
    (
      text: string,
      attachment: { id: string; name: string; kind: 'file'; path: string },
    ) => sendLive(text, [attachment]),
    [sendLive],
  )
  const onComposerNewSession = useCallback(() => {
    history.startNew()
    live.startNew()
  }, [history.startNew, live.startNew])
  const onComposerExport = useCallback(() => openDialog('export'), [openDialog])

  return (
    <section className="chat-page" data-testid="chat-page" data-sample={sample ? 'true' : 'false'}>
      <span className="sr-only" id="route-marker" data-testid="page-marker">
        {ROUTES_BY_ID.get('chat')?.marker}
      </span>
      <header className="chat-header" data-tauri-drag-region="deep">
        <Link className="chat-iconbtn chat-back" to="/" aria-label={t('chat.back')} title={t('chat.back')}>
          <Icon name="arrowLeft" size={16} />
        </Link>
        <div className="chat-head-main">
          <h1 className="chat-title">
            {/* A title only claims a conversation when there is one to name. */}
            {sample
              ? sampleChat.title
              : liveSession
                ? liveSession.title
                : live.status === 'unavailable'
                  ? t('chat.normal.title')
                  : t('chat.live.title')}
          </h1>
          {/* The subline is a second line of *different* information. Without a
              conversation there is nothing beside the page name to report here,
              and repeating the title below it (the empty page used to read
              "对话" twice) only made the header look like a mistake. */}
          {sample ? (
            <div className="chat-subline">
              <span>{sampleChat.agent}</span>
              <span className="sep">/</span>
              <span className="mono">{sampleChat.model}</span>
              <span className="sep">/</span>
              <span className="mono">{THINKING_LABELS[sampleChat.thinkingLevel]}</span>
              <span className="sep">/</span>
              <span className="mono">{t(`chat.composer.permission.${sampleChat.permission}` as MessageKey)}</span>
            </div>
          ) : null}
        </div>
        <div className="chat-head-actions">
          <button
            type="button"
            className="chat-iconbtn chat-history-toggle"
            aria-label={t('chat.history.title')}
            aria-expanded={historyOpen}
            onClick={() => setHistoryOpen(true)}
            ref={historyToggle}
          >
            <Icon name="layers" size={15} />
          </button>
          {sample ? (
            <>
              <button
                type="button"
                className="chat-badge chat-thil-trigger"
                onClick={(event) => openDialog('thil', event.currentTarget)}
              >
                <Icon name="message" size={11} />
                <span>{t('chat.badge.clarification')}</span>
              </button>
              <span className="chat-badge chat-tone-warn">
                <i className="chat-dot" aria-hidden="true" />
                {t('chat.badge.pendingAuth')}
              </span>
            </>
          ) : null}
          {/* No language switch here: the UI follows the system locale and the
              choice lives in 设置 → 语言. A one-click toggle in the page header
              was easy to hit by accident and made the header look like a demo. */}
          {/* Exporting needs a real conversation: the prototype still opens the
              dialog, and the live page writes the file through the host. */}
          <button
            type="button"
            className="chat-iconbtn chat-export"
            aria-label={t('chat.export')}
            title={sample || liveSession ? t('chat.export') : t('chat.action.unavailable')}
            disabled={!sample && !liveSession}
            onClick={(event) => openDialog('export', event.currentTarget)}
          >
            <Icon name="download" size={15} />
            <span className="chat-export-label">{t('chat.export')}</span>
          </button>
          <button
            type="button"
            className={`chat-iconbtn${railOpen ? ' is-on' : ''}`}
            data-testid="chat-rail-toggle"
            aria-label={t('chat.rail.toggle')}
            aria-expanded={railOpen}
            aria-controls="chat-rail"
            onClick={() => setRailOpen((open) => !open)}
            ref={railToggle}
          >
            <Icon name="panel" size={16} />
          </button>
          <button
            type="button"
            className="chat-iconbtn chat-more"
            aria-label={t('chat.more')}
            title={sample ? t('chat.thread.title') : t('chat.action.unavailable')}
            disabled={!sample}
            onClick={(event) => openDialog('thread', event.currentTarget)}
          >
            <Icon name="more" size={16} />
          </button>
        </div>
      </header>

      {sample ? (
        <div className="chat-sample-banner" data-testid="sample-banner" role="status">
          <Icon name="sparkle" size={12} />
          {t('chat.sampleBanner')}
        </div>
      ) : null}
      {notice ? (
        // Kept as a screen-reader-only status: the yellow banner used to stay
        // on screen forever after one action. Announce it, but do not paint it.
        <div className="chat-notice is-muted" data-testid="chat-notice" role="status">
          {notice}
        </div>
      ) : null}
      {toast ? (
        <div className="chat-toast" data-testid="chat-toast" role="status">
          <Icon name="check" size={14} />
          <span>{toast.message}</span>
          {toast.path ? (
            <button
              type="button"
              className="chat-btn chat-btn-sm chat-toast-reveal"
              data-testid="chat-toast-reveal"
              onClick={() => {
                const target = toast.path
                if (!target) return
                void revealExportedPath(target).catch((cause: unknown) => {
                  showNotice(
                    t('common.openFolderFailed', {
                      message: cause instanceof Error ? cause.message : String(cause),
                    }),
                  )
                })
              }}
            >
              <Icon name="folder" size={12} />
              {t('common.openFolder')}
            </button>
          ) : null}
        </div>
      ) : null}

      <div
        className={`chat-layout${railOpen ? ' rail-open' : ''}`}
        data-testid="chat-layout"
        style={{ '--rail-w': `${railWidth}px` } as React.CSSProperties}
      >
        <div className={`chat-thread-col${blankPage ? ' is-blank' : ''}`}>
          {/* The transcript keeps its own scroll box; the rail floats beside
              it inside this wrapper so it can centre without scrolling. */}
          <div className="chat-thread-viewport">
          <div
            className="chat-thread"
            data-testid="chat-thread"
            data-follow={followRef.current ? 'true' : 'false'}
            ref={threadRef}
            onScroll={onThreadScroll}
            onFocus={rememberActivityFocus}
            onContextMenu={onThreadContextMenu}
            onWheel={onThreadWheel}
            onTouchStart={onThreadTouchStart}
            onTouchMove={onThreadTouchMove}
            onPointerDown={onThreadPointerDown}
            onPointerUp={endThreadPointer}
            onPointerCancel={endThreadPointer}
            onKeyDown={onThreadKeyDown}
          >
            {sample ? (
              <div className="chat-thread-inner" data-testid="chat-message-list" aria-label={sampleChat.title}>
                {sampleChat.messages.map((message) => (
                  <MessageView
                    key={message.id}
                    message={message}
                    onOpenRail={openRail}
                    onDialog={(kind, trigger) => openDialog(kind, trigger)}
                    onNotice={showNotice}
                  />
                ))}
              </div>
            ) : live.status === 'loading' || (live.status === 'ready' && opening && transcript.length === 0) ? (
              // The ledger is being read: the session list at start-up, or the
              // conversation the reader just opened. Nothing is known about it
              // yet, so the page says only that it is checking — the "no model"
              // state would claim the history is gone while it is still loading.
              <div className="chat-empty" data-testid="chat-loading" role="status">
                <span className="chat-empty-icon">
                  <Icon name="refresh" size={22} />
                </span>
                <h2>{t('chat.live.loading')}</h2>
              </div>
            ) : live.status === 'error' ? (
              <div className="chat-empty" data-testid="chat-error" role="alert">
                <span className="chat-empty-icon">
                  <Icon name="alert" size={22} />
                </span>
                <h2>{t('chat.live.errorTitle')}</h2>
                <p>{t('chat.live.error', { message: live.error ?? '' })}</p>
              </div>
            ) : live.status === 'ready' && live.models.length === 0 && transcript.length === 0 ? (
              // A ready page with no model is not "connecting": the scan has
              // finished and nothing is enabled. Saying otherwise leaves the
              // reader watching a spinner that will never end. This state is
              // only for a page with nothing to read: a stored conversation
              // stays readable without a model, and disabling one must not hide
              // the turns already written down.
              <div className="chat-empty" data-testid="chat-connecting" role="status">
                <span className="chat-empty-icon">
                  <Icon name="brain" size={22} />
                </span>
                <h2>{t('chat.live.noModel')}</h2>
                {/* Straight to the section that fixes it: landing on the
                    general page left the user hunting for the model list. */}
                <Link to="/settings#models" className="chat-btn chat-btn-sm">
                  {t('chat.live.openSettings')}
                </Link>
              </div>
            ) : live.status === 'unavailable' ? (
              <div className="chat-empty" data-testid="chat-empty" role="status">
                <span className="chat-empty-icon">
                  <Icon name="message" size={22} />
                </span>
                <h2>{t('chat.empty.title')}</h2>
                <p>{t('chat.empty.body')}</p>
              </div>
            ) : liveSession ? (
              <div className="chat-thread-inner" data-testid="chat-message-list" aria-label={liveSession.title}>
                {transcript.map((message) => {
                  const runId = message.runId
                  return (
                    <TranscriptRow
                      key={message.id}
                      message={message}
                      fresh={message.id === freshId}
                      focusClass={focusRing(runId)}
                      speakerName={speakerName}
                      speakerAvatar={speakerAvatar}
                      parts={runId ? partsWithAnswer[runId] : undefined}
                      phase={runPhase(runId ? runStatus.get(runId) : undefined)}
                      disclosure={liveDisclosure}
                      sources={live.rail?.sources.length ?? 0}
                      stopReason={runId ? stopReasons[runId] : undefined}
                      runFailure={runId ? persistedRunErrors[runId] : undefined}
                      files={runId ? filesByRun[runId] : undefined}
                      usage={runId ? usageByRun[runId] : undefined}
                      showUsage={showUsage}
                      onCite={showSource}
                      onAnswerUi={answerUi}
                      onOpenPath={openPathLink}
                      onPathError={showNotice}
                      onNotice={showNotice}
                      onPreview={openPreview}
                    />
                  )
                })}
                <LiveTurnTimeline
                  showTimeline={showTimeline}
                  showUsage={showUsage}
                  events={live.turnEvents}
                  parts={liveParts}
                  disclosure={liveDisclosure}
                  pending={live.pending}
                  running={live.running}
                  startedAt={live.turnStartedAt}
                  failure={live.turnFailure}
                  agentLabel={speakerName}
                  agentAvatar={speakerAvatar}
                  sources={live.rail?.sources.length ?? 0}
                  onCite={showSource}
                  onAnswerUi={answerUi}
                  onApprove={(decision) => void live.approve(decision)}
                  onRetry={() => void live.retry()}
                  onOpenPath={openPathLink}
                  onPathError={showNotice}
                />
                {compactingContext && !compactSettled ? (
                  <CompactDivider
                    state="running"
                    testId="chat-compacting"
                    label={t('chat.compact.running')}
                    detail={t('chat.compact.runningHint')}
                  />
                ) : null}
                {/* Invisible spacer: sized so "scroll to bottom" pins the
                    newest question at the top and leaves the answer room. */}
                <div className="chat-thread-tail" data-testid="chat-thread-tail" ref={tailRef} aria-hidden="true" />
              </div>
            ) : blankPage ? null : (
              <div className="chat-empty" data-testid="chat-empty" role="status">
                <span className="chat-empty-icon">
                  <Icon name="message" size={22} />
                </span>
                <h2>{t('chat.live.emptyTitle')}</h2>
                <p>{t('chat.live.emptyBody')}</p>
              </div>
            )}
          </div>
          <ConversationMinimap
            turns={minimapTurns}
            containerRef={threadRef}
            onReaderScroll={onMinimapScroll}
            onReaderJump={onMinimapJump}
          />
          {!sample && !blankPage && scrollAway ? (
            <button
              type="button"
              className="chat-scroll-bottom"
              data-testid="chat-scroll-bottom"
              aria-label={t('chat.live.scrollToBottom')}
              title={t('chat.live.scrollToBottom')}
              onClick={jumpToBottom}
            >
              <Icon name="chevDown" size={16} />
            </button>
          ) : null}
          </div>

          {!sample && activeRuntime === 'pi' && subagent && !subagent.installed ? (
            <div
              className="chat-subagent-notice"
              data-testid="chat-subagent-notice"
              role="status"
            >
              <span className="chat-subagent-notice-icon">
                <Icon name="puzzle" size={14} />
              </span>
              <div className="chat-subagent-notice-copy">
                <b>{t('chat.subagent.missing')}</b>
                <small title={subagent.detail ?? subagent.extensionDir}>
                  {subagent.canInstall
                    ? t('chat.subagent.detail', { dir: subagent.extensionDir })
                    : t('chat.subagent.noSource')}
                </small>
              </div>
              <button
                type="button"
                className="chat-btn chat-btn-sm chat-subagent-notice-btn"
                data-testid="chat-subagent-install"
                disabled={!subagent.canInstall || subagentBusy}
                title={subagent.canInstall ? subagent.source : subagent.detail}
                onClick={installSubagent}
              >
                <Icon name="download" size={12} />
                {subagentBusy ? t('chat.subagent.installing') : t('chat.subagent.install')}
              </button>
            </div>
          ) : null}

          <ProjectAsideSlotContext.Provider
            value={
              sample ? undefined : (
                <div className="chat-subagent-slot">
                  <AgentActivityButton
                    agents={visibleAgents}
                    workers={workers}
                    open={subAgentOpen}
                    onToggle={() => setSubAgentOpen((open) => !open)}
                    activeId={subAgentActive}
                    onOpen={openSubAgent}
                    onArchive={archiveSubAgent}
                    onArchiveCompleted={archiveCompletedSubAgents}
                    onClose={() => setSubAgentOpen(false)}
                    {...nativePanelProps}
                  />
                </div>
              )
            }
          >
            <QueueAsideSlotContext.Provider
              value={
                sample ? undefined : (
                  <QueuedMessages
                    items={queue}
                    running={live.running}
                    onSteer={steerQueued}
                    onEdit={editQueued}
                    onDrop={dropQueued}
                    onMove={moveQueued}
                  />
                )
              }
            >
              <ContextAsideSlotContext.Provider
                value={
                  <ContextRing
                    windowSize={contextWindow}
                    used={contextUsed}
                    percent={live.context?.percent ?? null}
                    live={
                      live.running &&
                      live.context?.tokens !== null &&
                      live.context?.tokens !== undefined
                    }
                    canCompact={Boolean(liveSession) && !live.running}
                    compacting={compactingContext}
                    onCompact={compactLiveContext}
                  />
                }
              >
                <Composer
                  sample={sample}
                  live={composerLive}
                  language={language}
                  pickedAgent={pickedAgent}
                  setPickedAgent={setPickedAgent}
                  draftKey={draftKey}
                  permission={permission}
                  setPermission={setPermission}
                  onTrust={onComposerTrust}
                  thinking={thinking}
                  setThinking={setThinking}
                  onNotice={showNotice}
                  onProject={onComposerProject}
                  onDetachProject={detachProject}
                  onGrow={followComposerGrow}
                  workspaceLabel={
                    workspace.isDefault ? t('workspace.defaultName') : workspace.name
                  }
                  showWorkspace={sample || blankPage}
                  onMention={liveReady ? live.mention : undefined}
                  skills={composerSkills}
                  runtimeId={live.current?.session.runtimeId ?? live.model?.runtimeId ?? ''}
                  draftRequest={draftRequest}
                  insertRequest={insertRequest}
                  handoff={handoff}
                  onHandoffDone={onComposerHandoffDone}
                  onAutoSend={onComposerAutoSend}
                  onCompact={compactLiveContext}
                  onNewSession={onComposerNewSession}
                  onExport={onComposerExport}
                />
              </ContextAsideSlotContext.Provider>
            </QueueAsideSlotContext.Provider>
          </ProjectAsideSlotContext.Provider>
        </div>

        {railOpen ? (
          <button
            type="button"
            className="chat-rail-scrim"
            aria-label={t('chat.rail.closeScrim')}
            tabIndex={-1}
            onClick={() => {
              setRailOpen(false)
              railToggle.current?.focus()
            }}
          />
        ) : null}
        <ChatRail
          sample={sample}
          live={{
            view: live.rail,
            running: live.running,
            onTurn: jumpToTurn,
            onPreview: openPreview,
            preview:
              preview && (preview.origin === 'path' || liveSession)
                ? {
                    sessionId: preview.origin === 'session' ? liveSession?.id : undefined,
                    path: preview.path,
                    onClose: closePreview,
                  }
                : undefined,
            browser: browserControl,
            browserUrl,
            browserTabs,
            browserActiveId,
            onBrowserTabNew: newBrowserTab,
            onBrowserTabSelect: selectBrowserTab,
            onBrowserTabClose: closeBrowserTab,
          }}
          open={railOpen}
          tab={railTab}
          onTab={setRailTab}
          onNotice={showNotice}
          onResize={setRailWidth}
          width={railWidth}
          onClose={() => {
            setRailOpen(false)
            setRailTab('browser')
            closePreview()
            railToggle.current?.focus()
          }}
        />
        {sample ? null : (
          <SubAgentDrawer
            agent={activeAgent}
            onClose={() => setSubAgentActive(null)}
            onArchive={archiveSubAgent}
            onReturn={(runId, turn) => {
              setSubAgentActive(null)
              jumpToTurn(runId, turn)
            }}
            nativeRun={activeAgentNativeRun}
            nativeBusy={nativeSubagents.busy}
            nativeError={nativeSubagents.error}
            nativeReceipt={nativeSubagents.receipt}
            onNativeReattach={nativePanelProps.onNativeReattach}
            onNativeControl={nativePanelProps.onNativeControl}
          />
        )}
      </div>

      {historyOpen ? (
        <div className="chat-drawer-backdrop" onMouseDown={(event) => event.target === event.currentTarget && setHistoryOpen(false)}>
          <div className="chat-history-drawer" role="dialog" aria-modal="true" aria-label={t('chat.history.title')}>
            <ChatHistoryPanel
              sample={sample}
              live={
                sample
                  ? undefined
                  : {
                      sessions: history.sessions,
                      projects: history.projects,
                      activeId: history.activeId,
                      runningId: history.runningId,
                      activityId: history.activityId,
                      onOpen: openHistorySession,
                      onNew: () => {
                        history.startNew()
                        live.startNew()
                        setHistoryOpen(false)
                      },
                      onRename: renameHistorySession,
                      onPin: (id) => {
                        const session = history.sessions.find((item) => item.id === id)
                        void history.setPinned(id, !(session?.pinned ?? false))
                      },
                      onArchive: (id) => void history.setArchived(id, true),
                      onDelete: deleteHistorySession,
                      onFork: forkHistorySession,
                      onCompact: compactHistorySession,
                      onDetach: (id) => void history.detach(id),
                      onUnarchive: (id) => void history.setArchived(id, false),
                      notice: history.notice,
                      showArchived: history.showArchived,
                      onToggleArchived: () => history.setShowArchived(!history.showArchived),
                    }
              }
              variant="drawer"
              onClose={() => {
                setHistoryOpen(false)
                historyToggle.current?.focus()
              }}
            />
          </div>
        </div>
      ) : null}

      {selectionMenu ? (
        <SelectionMenu
          text={selectionMenu.text}
          x={selectionMenu.x}
          y={selectionMenu.y}
          onClose={() => setSelectionMenu(null)}
          onAdd={(text) => {
            setInsertRequest({ id: Date.now(), text })
            setSelectionMenu(null)
            showToast(t('chat.selection.added'))
          }}
          onNotice={showToast}
        />
      ) : null}

      <ChatDialogs
        kind={dialog}
        sample={sample}
        onClose={closeDialog}
        onNotice={showNotice}
        onExport={liveSession ? runExport : undefined}
        onConfirmTrust={() => setPermission('full')}
      />

    </section>
  )
}

/**
 * One historical transcript row, memoized against the streaming poll.
 *
 * Its message, parts, files and answers only change when the ledger or detail
 * changes. A live tick allocates a new poll array and updates the live bubble;
 * it must not re-parse every historical Markdown answer, fold every historical
 * activity list again, or replace the row's DOM nodes under the reader.
 */
const TranscriptRow = memo(function TranscriptRow({
  message,
  fresh,
  focusClass,
  speakerName,
  speakerAvatar,
  parts,
  phase,
  disclosure,
  sources,
  stopReason,
  runFailure,
  files,
  usage,
  showUsage,
  onCite,
  onAnswerUi,
  onOpenPath,
  onPathError,
  onNotice,
  onPreview,
}: {
  message: SessionMessage
  fresh: boolean
  focusClass: string
  speakerName: string
  speakerAvatar: string
  parts?: TurnPart[]
  phase: ReturnType<typeof runPhase>
  disclosure: DisclosureApi
  sources: number
  stopReason?: string
  /** The stored provider error when this run failed; rendered as a card. */
  runFailure?: string
  files?: { path: string; relative: string; bytes: number }[]
  usage?: TurnUsage
  showUsage: boolean
  onCite: () => void
  onAnswerUi: (request: UiRequest, answer: UiAnswer) => void
  onOpenPath: (path: string) => void
  onPathError: (message: string) => void
  onNotice: (message: string) => void
  onPreview: (path: string) => void
}) {
  const { t } = useI18n()
  const wake = message.role === 'user' ? wakeOf(message.meta) : null
  if (message.role === 'user' && wake) {
    return <WorkerReport report={wake} at={message.createdAt} />
  }
  if (message.role === 'user') {
    return (
      <article
        className={`chat-msg chat-msg-user${focusClass}`}
        data-testid="chat-message-user"
        data-anchor={message.id}
        data-run={message.runId}
        data-turn-anchor={turnId(message)}
        data-fresh={fresh ? 'true' : undefined}
      >
        <ContextChips meta={message.meta} />
        <div className="chat-body-with-copy chat-body-user">
          <div className="chat-bubble-wrap">
            <div className="chat-bubble">{message.text}</div>
          </div>
          <CopyButton text={message.text} role="user" />
        </div>
        {/* The clock is the reader's own: no zone to configure. */}
        <div className="chat-msg-meta" data-testid="chat-message-time">
          <time dateTime={message.createdAt} title={chatStamp(message.createdAt)}>
            {chatClock(message.createdAt)}
          </time>
        </div>
      </article>
    )
  }
  if (message.meta && (message.meta as { compacted?: boolean }).compacted) {
    return (
      <section
        className="chat-state-card is-quiet"
        data-testid="chat-message-compacted"
        role="status"
        aria-label={t('chat.compact.summaryTitle')}
      >
        <span className="chat-state-icon">
          <Icon name="archive" size={14} />
        </span>
        <div className="chat-state-copy">
          <b>{t('chat.compact.summaryTitle')}</b>
          <span className="chat-compact-summary">{message.text}</span>
        </div>
      </section>
    )
  }
  if (message.meta && (message.meta as { compaction?: string }).compaction === 'skipped') {
    return (
      <CompactDivider
        state="skipped"
        testId="chat-message-compact-skipped"
        label={t('chat.compact.skipped')}
        detail={
          (message.meta as { reason?: string }).reason === 'already_compacted'
            ? t('chat.compact.skippedAgain')
            : t('chat.compact.skippedSmall')
        }
      />
    )
  }
  if (message.meta && (message.meta as { compaction?: string }).compaction === 'done') {
    return (
      <CompactDivider
        state="done"
        testId="chat-message-compact-done"
        label={t('chat.compact.done')}
        detail={t('chat.compact.doneDetail', {
          folded: (message.meta as { collapsed?: number }).collapsed ?? 0,
          kept: (message.meta as { kept?: number }).kept ?? 0,
        })}
      />
    )
  }
  const note =
    stopReason === 'length'
      ? t('chat.compact.truncated', { reason: stopReason })
      : Boolean((message.meta as { noAnswer?: boolean } | undefined)?.noAnswer)
        ? t('chat.compact.noAnswer')
        : ''
  return (
    <article
      className={`chat-msg${focusClass}`}
      data-testid="chat-message-agent"
      data-anchor={message.id}
      data-run={message.runId}
    >
      <div className="chat-agent-head">
        <span className="chat-agent-badge" data-testid="chat-speaker-badge">
          <AgentAvatar avatar={speakerAvatar} name={speakerName} testId="chat-speaker-avatar" />
        </span>
        <span className="chat-agent-name" data-testid="chat-speaker-name">
          {speakerName}
        </span>
        <time
          className="chat-msg-time"
          data-testid="chat-message-time"
          dateTime={message.createdAt}
          title={chatStamp(message.createdAt)}
        >
          {chatClock(message.createdAt)}
        </time>
      </div>
      <div className="chat-body-with-copy chat-body-agent">
        {parts?.length ? (
          <TurnPartsList
            parts={parts}
            phase={phase}
            disclosure={disclosure}
            sources={sources}
            onCite={onCite}
            onAnswerUi={onAnswerUi}
            onOpenPath={onOpenPath}
            onPathError={onPathError}
          />
        ) : null}
        {/* The parts already carry the answer when the ledger has its text
            deltas; printing the stored message as well would show the same
            words twice. The message is the fallback for a turn whose deltas
            never landed. */}
        {parts?.some((part) => part.kind === 'text') ? null : message.text ? (
          <div className="chat-prose chat-live-text chat-markdown">
            <Markdown
              text={message.text}
              sources={sources}
              onCite={onCite}
              onOpenPath={onOpenPath}
              onPathError={onPathError}
            />
          </div>
        ) : null}
        {/* A turn with no answer has no words to copy: its row carries only the
            thinking and tool cards it produced. */}
        {message.text ? <CopyButton text={message.text} role="agent" /> : null}
        {/* Why this turn stops where it does. The runtime records how the model
            ended; `length` means the output ran out mid-stream, and a turn with
            no answer at all is its own case — both used to be a blank screen. */}
        {note ? (
          <p className="chat-msg-note" data-testid="chat-message-note" role="status">
            {note}
          </p>
        ) : null}
        {runFailure ? <FailureCard testId="chat-run-failure" message={runFailure} /> : null}
      </div>
      {/* The count stays under the answer after the turn is written; it used
          to exist only in the streaming bubble and vanished the moment the
          reply landed. */}
      {files?.length ? (
        <div className="chat-msg-files" data-testid="chat-message-files">
          {files.map((file) => (
            <ArtifactFileChip
              key={file.path}
              file={file}
              onPreview={() => onPreview(file.path)}
              onError={onNotice}
            />
          ))}
        </div>
      ) : null}
      {showUsage && usage ? (
        <div className="chat-msg-meta">
          <UsageLine usage={usage} />
        </div>
      ) : null}
    </article>
  )
})

/** An output file under an answer: click previews, right-click opens the path menu. */
function ArtifactFileChip({
  file,
  onPreview,
  onError,
}: {
  file: { path: string; relative: string; bytes: number }
  onPreview: () => void
  onError: (message: string) => void
}) {
  const [at, setAt] = useState<{ x: number; y: number } | null>(null)
  return (
    <>
      <button
        type="button"
        className="chat-file-chip"
        data-testid="chat-message-file"
        title={file.path}
        onClick={onPreview}
        onContextMenu={(event) => {
          event.preventDefault()
          event.stopPropagation()
          setAt({ x: event.clientX, y: event.clientY })
        }}
      >
        <Icon name="file" size={11} />
        <span className="chat-file-chip-name">{file.relative}</span>
        <small>{prettySize(file.bytes)}</small>
      </button>
      {at ? (
        <PathActionMenu
          path={file.path}
          x={at.x}
          y={at.y}
          onClose={() => setAt(null)}
          onError={onError}
        />
      ) : null}
    </>
  )
}

function MessageView({
  message,
  onOpenRail,
  onDialog,
  onNotice,
}: {
  message: SampleMessage
  onOpenRail: (tab: RailTab) => void
  onDialog: (kind: ChatDialogKind, trigger: HTMLElement) => void
  onNotice: (message: string) => void
}) {
  const { t } = useI18n()
  if (message.kind === 'user') {
    return (
      <article
        className="chat-msg chat-msg-user"
        data-testid="chat-message-user"
        data-turn-anchor={`sample-${message.id}`}
      >
        <div className="chat-bubble">{message.text}</div>
        <div className="chat-msg-meta">
          <span>{message.author}</span>
          <span>·</span>
          <span>{message.time}</span>
        </div>
      </article>
    )
  }
  if (message.kind === 'clarification') {
    return (
      <article className="chat-msg" data-testid="chat-message-clarification">
        <section className="chat-inline-clarification" role="status" aria-label={t('chat.clarification.kicker')}>
          <div className="chat-inline-mark">
            <Icon name="message" size={15} />
          </div>
          <div className="chat-inline-main">
            <div className="chat-inline-kicker">{t('chat.clarification.kicker')}</div>
            <h3>{message.title}</h3>
            <p>{message.body}</p>
            <div className="chat-inline-note">
              <Icon name="shield" size={11} />
              {message.note}
            </div>
          </div>
          <button
            type="button"
            className="chat-btn chat-btn-sm"
            onClick={(event) => onDialog('thil', event.currentTarget)}
          >
            {t('chat.clarification.view')}
          </button>
        </section>
      </article>
    )
  }
  if (message.kind === 'state') {
    const actionKeys: Record<NonNullable<Extract<SampleMessage, { kind: 'state' }>['actions']>[number], MessageKey> = {
      detail: 'chat.state.detail',
      retry: 'chat.state.retry',
      login: 'chat.state.login',
      compress: 'chat.state.compress',
      branch: 'chat.state.branch',
      continue: 'chat.state.continue',
    }
    return (
      <section
        className={`chat-state-card chat-tone-${message.tone}`}
        role={message.role}
        aria-label={message.title}
        data-testid="chat-state-card"
      >
        <span className="chat-state-icon">
          <Icon name={message.tone === 'danger' ? 'alert' : message.tone === 'warn' ? 'pause' : 'refresh'} size={14} />
        </span>
        <div className="chat-state-copy">
          <b>{message.title}</b>
          <span>{message.body}</span>
        </div>
        {message.actions?.map((action) => (
          <button key={action} type="button" className="chat-btn chat-btn-sm" onClick={() => onNotice(t('chat.sample.notice'))}>
            {t(actionKeys[action])}
          </button>
        ))}
      </section>
    )
  }

  return (
    <article className="chat-msg" data-testid="chat-message-agent">
      <div className="chat-agent-head">
        <span className="chat-agent-badge">{message.agent.slice(0, 1)}</span>
        <span className="chat-agent-name">{message.agent}</span>
        {message.badge === 'failed' ? <span className="chat-badge chat-tone-danger">{t('chat.tool.failed')}</span> : null}
      </div>

      {message.thinking ? (
        <ThinkingBlock title={message.thinking.title} steps={message.thinking.steps} initialOpen={message.thinking.open} />
      ) : null}

      {message.tools?.map((tool) => <ToolBlock key={tool.name} tool={tool} />)}

      {message.prose ? <Prose prose={message.prose} /> : null}

      {message.meta ? (
        <div className="chat-msg-meta">
          <span className="mono">{message.meta.tokens}</span>
          <span>·</span>
          <span>{message.meta.time}</span>
          <span className="chat-msg-actions">
            <button type="button" className="chat-iconbtn" aria-label={t('chat.message.copy')} onClick={() => onNotice(t('chat.notice.copy'))}>
              <Icon name="copy" size={13} />
            </button>
            <button
              type="button"
              className="chat-iconbtn"
              aria-label={t('chat.message.regenerate')}
              onClick={() => onNotice(t('chat.sample.notice'))}
            >
              <Icon name="refresh" size={13} />
            </button>
          </span>
        </div>
      ) : null}

      {message.artifacts ? (
        <button type="button" className="chat-turn-artifacts" data-testid="chat-turn-artifacts" onClick={() => onOpenRail('artifacts')}>
          <span className="chat-turn-artifacts-icon">
            <Icon name="file" size={13} />
          </span>
          <span>
            <b>{t('chat.message.artifacts', { count: message.artifacts.count })}</b>
            <small>{message.artifacts.files}</small>
          </span>
          <span className="chat-turn-artifacts-open">
            {t('chat.message.openArtifacts')} <Icon name="chevron" size={11} />
          </span>
        </button>
      ) : null}

      {message.confirm ? <ConfirmCard onNotice={onNotice} /> : null}

      {message.stream ? (
        <div className="chat-stream-status" role="status">
          <span className="chat-live-dot" aria-hidden="true" />
          <span>{t('chat.status.paused', { tokens: '412' })}</span>
          <span className="chat-caret" aria-hidden="true" />
        </div>
      ) : null}
    </article>
  )
}

function ThinkingBlock({ title, steps, initialOpen = false }: { title: string; steps: string[]; initialOpen?: boolean }) {
  const { t } = useI18n()
  const [open, setOpen] = useState(initialOpen)
  return (
    <section className={`chat-thinking${open ? ' is-open' : ''}`} data-testid="chat-thinking" aria-expanded={open}>
      <button type="button" className="chat-thinking-head" aria-label={t('chat.thinking.toggle')} onClick={() => setOpen((value) => !value)}>
        <Icon name="brain" size={14} />
        <span>{title}</span>
        <span className="chat-thinking-chevron" aria-hidden="true">
          <Icon name="chevron" size={12} />
        </span>
      </button>
      {open ? (
        <div className="chat-thinking-body">
          {steps.map((step, index) => (
            <div className="chat-thinking-step" key={step}>
              <span className="chat-thinking-num">{index + 1}</span>
              <span>{step}</span>
            </div>
          ))}
        </div>
      ) : null}
    </section>
  )
}

function ToolBlock({ tool }: { tool: ChatTool }) {
  const { t } = useI18n()
  const [open, setOpen] = useState(false)
  return (
    <section className={`chat-tool${open ? ' is-open' : ''}`} data-testid="chat-tool" aria-expanded={open}>
      <button type="button" className="chat-tool-row" aria-label={t('chat.tool.toggle')} onClick={() => setOpen((value) => !value)}>
        <span className="chat-tool-icon">
          <Icon name={tool.icon} size={12} />
        </span>
        <span className="chat-tool-name">{tool.name}</span>
        <span className="chat-tool-arg">{tool.arg}</span>
        {tool.status === 'pending' ? <span className="chat-badge chat-tone-warn">{t('chat.tool.pending')}</span> : null}
        <span className="chat-tool-duration">{tool.duration}</span>
        <span className="chat-tool-caret" aria-hidden="true">
          <Icon name="chevron" size={12} />
        </span>
      </button>
      {open ? <pre className="chat-tool-body">{tool.body}</pre> : null}
    </section>
  )
}

function Prose({ prose }: { prose: ChatProse }) {
  const { t } = useI18n()
  return (
    <div className="chat-prose">
      <p>{prose.intro}</p>
      {prose.bullets ? (
        <ul>
          {prose.bullets.map((bullet) => (
            <li key={bullet.lead}>
              <strong>{bullet.lead}</strong>
              {bullet.text ? `：${bullet.text}` : null}
              {bullet.code ? <code>{bullet.code}</code> : null}
              {bullet.cite ? (
                <button type="button" className="chat-cite" aria-label={t('chat.message.cite', { num: bullet.cite })}>
                  {bullet.cite}
                </button>
              ) : null}
            </li>
          ))}
        </ul>
      ) : null}
      {prose.closing ? <p>{prose.closing}</p> : null}
    </div>
  )
}

function ConfirmCard({ onNotice }: { onNotice: (message: string) => void }) {
  const { t } = useI18n()
  return (
    <section className="chat-confirm" role="alert" aria-label={t('chat.confirm.title')}>
      <div className="chat-confirm-head">
        <Icon name="shield" size={14} />
        <span>{t('chat.confirm.title')}</span>
        <span className="chat-badge chat-tone-warn">{t('chat.confirm.risk')}</span>
      </div>
      <div className="chat-confirm-body">
        <p>{t('chat.confirm.desc')}</p>
        <pre className="chat-confirm-code">{`write  docs/migration/v1-to-v2-plan.md   3.4 KB
scope docs/**                               允许
副作用 新增文件（无覆盖）`}</pre>
      </div>
      <div className="chat-confirm-foot">
        <span>{t('chat.confirm.hint')}</span>
        <button type="button" className="chat-btn chat-btn-sm" onClick={() => onNotice(t('chat.notice.approval'))}>
          {t('chat.confirm.deny')}
        </button>
        <button type="button" className="chat-btn chat-btn-sm" onClick={() => onNotice(t('chat.notice.approval'))}>
          {t('chat.confirm.always')}
        </button>
        <button type="button" className="chat-btn chat-btn-sm chat-btn-primary" onClick={() => onNotice(t('chat.notice.approval'))}>
          {t('chat.confirm.once')}
        </button>
      </div>
    </section>
  )
}

/** `400K`, `1M`, `128000` → tokens. An unparseable label is not a number. */
export function parseWindowSize(label: string | undefined): number {
  if (!label) return 0
  const match = /^\s*([\d.]+)\s*([kKmM]?)\s*$/.exec(label)
  if (!match) return 0
  const value = Number(match[1])
  if (!Number.isFinite(value) || value <= 0) return 0
  const scale = match[2].toLowerCase() === 'k' ? 1_000 : match[2].toLowerCase() === 'm' ? 1_000_000 : 1
  return Math.round(value * scale)
}

/**
 * The one row that reports a context compaction, in the transcript.
 *
 * A hairline rule with a centred label, not a card: compaction is a note about
 * what happened to the conversation, and a boxed card between two messages
 * reads like something the assistant said. The same component draws the
 * placeholder while the runtime is working and the stored outcome afterwards,
 * so the row changes its words and keeps its place.
 */
export function CompactDivider({
  state,
  label,
  detail,
  testId,
}: {
  state: 'running' | 'done' | 'skipped' | 'failed'
  label: string
  detail?: string
  testId: string
}) {
  return (
    <section
      className={`chat-compact-status is-${state}`}
      data-testid={testId}
      role="status"
      aria-live={state === 'running' ? 'polite' : undefined}
      aria-label={label}
    >
      <span className="chat-compact-rule" aria-hidden="true" />
      <span className="chat-compact-body">
        <b>{label}</b>
        {detail ? <small>{detail}</small> : null}
      </span>
      <span className="chat-compact-rule" aria-hidden="true" />
    </section>
  )
}

/**
 * How full the model's context window is; the number comes from pi when the
 * session has one, otherwise from the model's advertised window. Hovering opens
 * a themed card with the numbers, and — when idle on a real session — a compact
 * action. While a turn runs the ring is read-only, and its number follows the
 * runtime's own reports for the turn in flight.
 */
export function ContextRing({
  windowSize,
  used,
  percent,
  live = false,
  canCompact = false,
  compacting = false,
  onCompact,
}: {
  windowSize: number
  used: number | null
  percent: number | null
  /**
   * The number comes from the turn in flight, not from a finished measurement.
   *
   * Same quantity, different moment: it is the runtime's own report for the
   * last request it made, which is what makes the gauge move while the answer
   * is still being written.
   */
  live?: boolean
  /** Only an idle, real session can be compacted. */
  canCompact?: boolean
  compacting?: boolean
  onCompact?: () => void
}) {
  const { t } = useI18n()
  const [open, setOpen] = useState(false)
  // The card floats above the ring with a gap between them. Leaving the ring
  // used to close the card immediately, so the pointer died in that gap before
  // reaching the compact button. Hold the card briefly on leave and cancel the
  // close as soon as the pointer is over the card (or back on the ring).
  const closeTimer = useRef<number | null>(null)
  const keepOpen = () => {
    if (closeTimer.current !== null) {
      window.clearTimeout(closeTimer.current)
      closeTimer.current = null
    }
    setOpen(true)
  }
  const closeSoon = () => {
    if (closeTimer.current !== null) window.clearTimeout(closeTimer.current)
    closeTimer.current = window.setTimeout(() => {
      closeTimer.current = null
      setOpen(false)
    }, 220)
  }
  useEffect(
    () => () => {
      if (closeTimer.current !== null) window.clearTimeout(closeTimer.current)
    },
    [],
  )
  const ratio = percent ?? (used !== null && windowSize > 0 ? (used * 100) / windowSize : 0)
  const shown = Math.max(0, Math.min(100, ratio))
  const circumference = 2 * Math.PI * 13
  const label = windowSize > 0 ? (windowSize >= 1_000_000 ? `${windowSize / 1_000_000}M` : `${Math.round(windowSize / 1_000)}K`) : '—'
  const detail =
    used === null
      ? t('chat.context.modelOnly', { window: label })
      : t('chat.context.used', { used: used.toLocaleString(), window: label })
  const tooltip = `${t('chat.context.label', { window: label, percent: Math.round(shown) })} · ${detail}`
  return (
    <span
      className="chat-context-wrap"
      data-testid="chat-context-wrap"
      onMouseEnter={keepOpen}
      onMouseLeave={closeSoon}
    >
      <span
        className="chat-context"
        data-testid="chat-context"
        data-percent={shown.toFixed(1)}
        title={tooltip}
        aria-label={tooltip}
        role="img"
        tabIndex={0}
        onFocus={keepOpen}
        onBlur={closeSoon}
      >
        <svg width="18" height="18" viewBox="0 0 32 32" aria-hidden="true">
          <circle cx="16" cy="16" r="13" fill="none" stroke="var(--border-strong)" strokeWidth="3" />
          <circle
            cx="16"
            cy="16"
            r="13"
            fill="none"
            stroke="var(--accent)"
            strokeWidth="3"
            strokeLinecap="round"
            strokeDasharray={`${(shown / 100) * circumference} ${circumference}`}
            transform="rotate(-90 16 16)"
          />
        </svg>
      </span>
      {open ? (
        <span
          className="chat-context-card"
          role="tooltip"
          data-testid="chat-context-card"
          onMouseEnter={keepOpen}
          onMouseLeave={closeSoon}
        >
          <span className="chat-context-card-head">
            <Icon name="sparkle" size={12} />
            <b>{t('chat.context.label', { window: label, percent: Math.round(shown) })}</b>
          </span>
          <span className="chat-context-card-row">{detail}</span>
          {live ? (
            <span className="chat-context-card-row is-live" data-testid="chat-context-live">
              {t('chat.context.live')}
            </span>
          ) : null}
          {canCompact ? (
            <button
              type="button"
              className="chat-context-compact"
              data-testid="chat-context-compact"
              disabled={compacting}
              onClick={() => {
                if (closeTimer.current !== null) window.clearTimeout(closeTimer.current)
                closeTimer.current = null
                onCompact?.()
                setOpen(false)
              }}
            >
              <Icon name="file" size={12} />
              {compacting ? '…' : t('chat.context.compact')}
            </button>
          ) : null}
        </span>
      ) : null}
    </span>
  )
}

/**
 * Messages written while a turn was still streaming.
 *
 * Above the field, not inside it: the draft below is the *next* thing the
 * reader is writing, and the queue is what they already wrote. Sending one into
 * the live run is a deliberate click — pi folds it in at its next step.
 */
export function QueuedMessages({
  items,
  running,
  onSteer,
  onEdit,
  onDrop,
  onMove,
}: {
  items: QueuedTurn[]
  running: boolean
  onSteer: (id: string) => void
  onEdit: (id: string) => void
  onDrop: (id: string) => void
  /** Reorder by dragging: `from` lands where `to` was. */
  onMove: (from: string, to: string) => void
}) {
  const { t } = useI18n()
  const [dragging, setDragging] = useState<string | null>(null)
  if (items.length === 0) return null
  return (
    <div className="chat-queue" data-testid="chat-queue">
      <ul className="chat-queue-list" title={t('chat.queue.hint')}>
        {items.map((item) => (
          <li
            key={item.id}
            className={`chat-queue-item${dragging === item.id ? ' is-dragging' : ''}`}
            data-testid="chat-queue-item"
            draggable
            onDragStart={(event) => {
              setDragging(item.id)
              event.dataTransfer.effectAllowed = 'move'
              // A drag needs a payload before the browser will start it.
              event.dataTransfer.setData('text/plain', item.id)
            }}
            onDragOver={(event) => {
              event.preventDefault()
              event.dataTransfer.dropEffect = 'move'
            }}
            onDrop={(event) => {
              event.preventDefault()
              const from = event.dataTransfer.getData('text/plain') || dragging
              if (from && from !== item.id) onMove(from, item.id)
              setDragging(null)
            }}
            onDragEnd={() => setDragging(null)}
          >
            <span className="chat-queue-grip" aria-hidden="true">
              <Icon name="grip" size={13} />
            </span>
            <div className="chat-queue-body">
              <p title={item.text}>{item.text}</p>
              {item.refs.length > 0 ? (
                <span className="chat-queue-refs" data-testid="chat-queue-refs">
                  {item.refs.map((ref, index) => (
                    <span
                      key={`${ref.kind}:${ref.path}:${index}`}
                      className="chat-context-chip"
                      data-testid="chat-queue-ref"
                      title={ref.path}
                    >
                      <Icon name={ref.kind === 'skill' ? 'puzzle' : ref.kind === 'dir' ? 'folder' : 'file'} size={11} />
                      <b>{ref.label ?? ref.path.split(/[\\/]/).pop() ?? ref.kind}</b>
                    </span>
                  ))}
                </span>
              ) : null}
            </div>
            <div className="chat-queue-actions">
              <button
                type="button"
                className="chat-queue-btn"
                data-testid="chat-queue-steer"
                disabled={!running}
                aria-label={t('chat.queue.steer')}
                title={running ? t('chat.queue.steer') : t('chat.queue.steerFailed')}
                onClick={() => onSteer(item.id)}
              >
                <Icon name="send" size={12} />
              </button>
              <button
                type="button"
                className="chat-queue-btn"
                data-testid="chat-queue-edit"
                aria-label={t('chat.queue.edit')}
                title={t('chat.queue.edit')}
                onClick={() => onEdit(item.id)}
              >
                <Icon name="pen" size={12} />
              </button>
              <button
                type="button"
                className="chat-queue-btn"
                data-testid="chat-queue-drop"
                aria-label={t('chat.queue.remove')}
                title={t('chat.queue.remove')}
                onClick={() => onDrop(item.id)}
              >
                <Icon name="trash" size={12} />
              </button>
            </div>
          </li>
        ))}
      </ul>
    </div>
  )
}

type MenuOption = {
  value: string
  label: string
  avatar?: string
  detail?: string
  /** Only this row is the red "完全访问" warning — never the whole menu. */
  danger?: boolean
  disabled?: boolean
}
type MenuGroup = { label?: string; options: MenuOption[] }

/**
 * The composer's selects were native <select> elements. WebView2 paints their
 * popup with the OS palette (white strips in dark mode), so they could never
 * match the theme; tinting the danger one red also tinted every option. This is
 * a DOM listbox: themed in both modes, keyboard-driven, and only the one
 * dangerous row — plus its trigger once chosen — wears red.
 */
function ComposerMenu({
  testId,
  menuTestId,
  label,
  tip,
  icon,
  value,
  groups,
  disabled,
  danger,
  emptyLabel,
  headAction,
  onPick,
  width = 320,
}: {
  testId: string
  menuTestId: string
  label: string
  tip?: string
  icon: string
  value: string
  groups: MenuGroup[]
  disabled?: boolean
  danger?: boolean
  /** Shown while nothing is picked, instead of an empty trigger. */
  emptyLabel?: string
  /** An action pinned to the top-right of the open menu: the model picker's
   *  refresh belongs beside the list it refreshes, not in the composer bar. */
  headAction?: {
    label: string
    busy?: boolean
    disabled?: boolean
    testId?: string
    onClick: () => void
  }
  onPick: (value: string) => void
  width?: number
}) {
  const [open, setOpen] = useState(false)
  const [pos, setPos] = useState<{ left: number; bottom: number } | null>(null)
  const [active, setActive] = useState(0)
  const triggerRef = useRef<HTMLButtonElement>(null)
  const popRef = useRef<HTMLDivElement>(null)

  const options = groups.flatMap((group) => group.options)
  // A trigger with no pick yet must still say what it is waiting for. A blank
  // button beside the field read as broken, and the long "enable a model in
  // Settings" sentence did not belong on a compact control.
  const empty = value === '' && emptyLabel ? emptyLabel : ''
  const currentLabel = options.find((option) => option.value === value)?.label ?? (empty || value)

  const place = () => {
    const rect = triggerRef.current?.getBoundingClientRect()
    if (!rect) return
    setPos({
      left: Math.min(Math.max(8, rect.left), Math.max(8, window.innerWidth - width - 8)),
      bottom: window.innerHeight - rect.top + 8,
    })
  }
  const show = () => {
    if (disabled) return
    place()
    setActive(Math.max(0, options.findIndex((option) => option.value === value)))
    setOpen(true)
  }
  const hide = (focus = false) => {
    setOpen(false)
    if (focus) triggerRef.current?.focus()
  }

  useEffect(() => {
    if (!open) return
    const onOutside = (event: Event) => {
      const node = event.target as Node | null
      if (!node) return
      const path = typeof event.composedPath === 'function' ? event.composedPath() : []
      if (triggerRef.current && (triggerRef.current.contains(node) || path.includes(triggerRef.current))) return
      if (popRef.current && (popRef.current.contains(node) || path.includes(popRef.current))) return
      setOpen(false)
    }
    const onMove = () => place()
    document.addEventListener('pointerdown', onOutside, true)
    document.addEventListener('mousedown', onOutside, true)
    window.addEventListener('resize', onMove)
    window.addEventListener('scroll', onMove, true)
    return () => {
      document.removeEventListener('pointerdown', onOutside, true)
      document.removeEventListener('mousedown', onOutside, true)
      window.removeEventListener('resize', onMove)
      window.removeEventListener('scroll', onMove, true)
    }
  }, [open, width])

  // Roving focus: exactly one row is tabbable, and it follows the arrow keys.
  useEffect(() => {
    if (!open) return
    popRef.current?.querySelectorAll<HTMLElement>('[data-menu-option]')[active]?.focus()
  }, [open, active])

  const pick = (option: MenuOption) => {
    if (option.disabled) return
    hide()
    onPick(option.value)
  }
  const onTriggerKey = (event: KeyboardEvent) => {
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp' || event.key === 'Enter' || event.key === ' ') {
      event.preventDefault()
      if (!open) show()
    } else if (event.key === 'Escape' && open) {
      event.preventDefault()
      hide()
    }
  }
  const onMenuKey = (event: KeyboardEvent) => {
    const enabled = options.map((option, index) => ({ option, index })).filter((row) => !row.option.disabled)
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault()
      const direction = event.key === 'ArrowDown' ? 1 : -1
      const at = enabled.findIndex((row) => row.index === active)
      const next = enabled[(at + direction + enabled.length) % enabled.length]
      if (next) setActive(next.index)
    } else if (event.key === 'Home' || event.key === 'End') {
      event.preventDefault()
      const next = event.key === 'Home' ? enabled[0] : enabled[enabled.length - 1]
      if (next) setActive(next.index)
    } else if (event.key === 'Enter' || event.key === ' ') {
      event.preventDefault()
      if (options[active]) pick(options[active])
    } else if (event.key === 'Escape') {
      event.preventDefault()
      hide(true)
    } else if (event.key === 'Tab') {
      hide()
    }
  }

  let index = -1
  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        className={`chat-ctl chat-menu-trigger${danger ? ' is-danger' : ''}${open ? ' is-open' : ''}`}
        data-testid={testId}
        data-value={value}
        aria-label={label}
        title={tip ?? label}
        aria-haspopup="listbox"
        aria-expanded={open}
        disabled={disabled}
        onClick={() => (open ? hide() : show())}
        onKeyDown={onTriggerKey}
      >
        <Icon name={icon} size={13} />
        <span className="chat-menu-value">{currentLabel}</span>
        <Icon name="chevDown" size={11} />
      </button>
      {open && pos ? (
        <div
          ref={popRef}
          className="chat-menu-pop"
          data-testid={menuTestId}
          role="listbox"
          aria-label={label}
          style={{ left: pos.left, bottom: pos.bottom, width }}
          onKeyDown={onMenuKey}
        >
          {headAction ? (
            <div className="chat-menu-head" role="presentation">
              <button
                type="button"
                className={`sync-btn chat-menu-sync${headAction.busy ? ' is-busy' : ''}`}
                aria-label={headAction.label}
                title={headAction.label}
                aria-busy={headAction.busy}
                disabled={headAction.disabled || headAction.busy}
                data-testid={headAction.testId}
                // The click must not read as a pick: the menu stays open so the
                // refreshed list is right there when the answer lands.
                onClick={(event) => {
                  event.stopPropagation()
                  headAction.onClick()
                }}
              >
                <Icon name="refresh" size={13} />
              </button>
            </div>
          ) : null}
          {groups.map((group, groupIndex) => (
            <div className="chat-menu-group" key={groupIndex}>
              {group.label ? <div className="chat-menu-group-label">{group.label}</div> : null}
              {group.options.map((option) => {
                index += 1
                const row = index
                const selected = option.value === value
                return (
                  <button
                    key={`${option.value}:${row}`}
                    type="button"
                    role="option"
                    data-menu-option
                    data-testid={`${menuTestId}-option`}
                    data-value={option.value}
                    aria-selected={selected}
                    disabled={option.disabled}
                    className={`chat-menu-option${selected ? ' is-selected' : ''}${option.danger ? ' is-danger' : ''}`}
                    tabIndex={row === active ? 0 : -1}
                    onMouseEnter={() => setActive(row)}
                    onClick={() => pick(option)}
                  >
                    <span className="chat-menu-option-main">
                      <span className="chat-menu-option-label">
                        {option.avatar !== undefined ? (
                          <AgentAvatar avatar={option.avatar} name={option.label} className="chat-menu-option-avatar" size={18} />
                        ) : null}
                        {option.label}
                      </span>
                      {option.detail ? <span className="chat-menu-option-detail">{option.detail}</span> : null}
                    </span>
                    {selected ? <Icon name="check" size={13} /> : null}
                  </button>
                )
              })}
            </div>
          ))}
        </div>
      ) : null}
    </>
  )
}

/** A background worker's report: the turn a worker woke, not the user typing. */
export type WakeReport = {
  id: string
  agent: string
  task?: string
  status: 'running' | 'completed' | 'failed' | 'interrupted'
  text?: string
  error?: string
}

function wakeOf(meta?: Record<string, unknown>): WakeReport | null {
  const wake = meta?.wake
  if (!wake || typeof wake !== 'object') return null
  const report = wake as WakeReport
  return typeof report.agent === 'string' && report.agent !== '' ? report : null
}

/**
 * The worker's report stands where a user message would, because it is what
 * started this turn. It is not the reader's words, so it is not a bubble: the
 * card says who spoke, what they were asked, and what came back.
 */
export function WorkerReport({ report, at }: { report: WakeReport; at: string }) {
  const { t } = useI18n()
  const [open, setOpen] = useState(false)
  const panelId = useId()
  const failed = report.status === 'failed' || report.status === 'interrupted'
  const body = failed ? (report.error ?? report.text ?? '') : (report.text ?? '')
  return (
    <article
      className={`chat-worker-report${failed ? ' is-failed' : ''}${open ? ' is-open' : ''}`}
      data-testid="chat-worker-report"
      data-status={report.status}
      data-agent={report.agent}
    >
      <button
        type="button"
        className="chat-worker-report-head"
        aria-label={t('chat.worker.toggle')}
        aria-expanded={open}
        aria-controls={panelId}
        onClick={() => setOpen((value) => !value)}
      >
        <span className="chat-worker-report-icon">
          <Icon name={failed ? 'alert' : 'bot'} size={13} />
        </span>
        <b>{report.agent}</b>
        <span className="chat-worker-report-state">
          {t(failed ? 'chat.worker.failed' : 'chat.worker.completed')}
        </span>
        <time dateTime={at} title={chatStamp(at)}>
          {chatClock(at)}
        </time>
        <span className="chat-worker-report-caret" aria-hidden="true">
          <Icon name="chevron" size={12} />
        </span>
      </button>
      {open ? (
        <div className="chat-worker-report-panel" id={panelId} role="group">
          {report.task ? (
            <div className="chat-worker-report-task" data-testid="chat-worker-report-task" title={report.task}>
              {report.task}
            </div>
          ) : null}
          <div className="chat-worker-report-body" data-testid="chat-worker-report-body">
            {body || t('chat.worker.empty')}
          </div>
        </div>
      ) : null}
    </article>
  )
}

/**
 * Dynamic composer surroundings live in their own context slots.
 *
 * The field owns draft and menu state inside the memoized Composer. Context
 * ring updates, queued rows and the sub-agent button change every time a turn
 * reports usage or work, and passing them as element props would re-render the
 * whole field on every such update. A context consumer updates by itself while
 * the memoized Composer — and its textarea — stays untouched.
 */
const ProjectAsideSlotContext = createContext<ReactNode>(null)
const QueueAsideSlotContext = createContext<ReactNode>(null)
const ContextAsideSlotContext = createContext<ReactNode>(null)
function ProjectAsideSlot() {
  return <>{useContext(ProjectAsideSlotContext)}</>
}
function QueueAsideSlot() {
  return <>{useContext(QueueAsideSlotContext)}</>
}
function ContextAsideSlot() {
  return <>{useContext(ContextAsideSlotContext)}</>
}

function ComposerImpl({
  sample,
  live,
  language,
  pickedAgent,
  setPickedAgent,
  draftKey,
  permission,
  setPermission,
  onTrust,
  thinking,
  setThinking,
  onNotice,
  onProject,
  onDetachProject,
  onGrow,
  workspaceLabel,
  showWorkspace,
  onMention,
  skills,
  runtimeId,
  draftRequest,
  insertRequest,
  handoff,
  onHandoffDone,
  onAutoSend,
  onCompact,
  onNewSession,
  onExport,
}: {
  sample: boolean
  live: LiveComposer | null
  language: Language
  pickedAgent: string
  setPickedAgent: (id: string) => void
  /** Which conversation's draft/attachment bucket the composer is editing. */
  draftKey: string
  /** Trust level the next turn runs with; see `PermissionMode`. */
  permission: PermissionMode
  setPermission: (next: PermissionMode) => void
  /** Ask the page for the confirmation a switch to `full` requires. */
  onTrust: () => void
  /** Thinking level the next turn runs with; see `ThinkingLevel`. */
  thinking: ThinkingLevel
  setThinking: (next: ThinkingLevel) => void
  onNotice: (message: string) => void
  onProject: (trigger: HTMLElement) => void
  /** Drop the project association; the folder itself is never touched. */
  onDetachProject: () => void
  /** Called after the field changed height, so the transcript can follow. */
  onGrow?: () => void
  /** Directory the next conversation runs in, shown on the project chip. */
  workspaceLabel: string
  /**
   * The project chip, which belongs to the blank page only.
   *
   * A conversation keeps its folder in the ledger (the sidebar groups by it);
   * above the field it was one more thing to read every turn, and the design
   * leaves the composer to the conversation. Detaching an existing chat lives
   * in the history row's menu, where the grouping is visible.
   */
  showWorkspace: boolean
  /** Ask the host which files this project offers for `@`. */
  onMention?: (query: string) => Promise<ContextEntry[]>
  /** Installed skills from the live catalog, filtered to this session's runtime. */
  skills: CatalogSkill[]
  runtimeId: string
  /** A queued message handed back for editing; the id makes each handoff fire once. */
  draftRequest?: { id: number; text: string; refs: ContextRef[] } | null
  /** Text selected in the transcript and inserted at the composer's caret. */
  insertRequest?: { id: number; text: string } | null
  /** A transcript handed over from a meeting page; fills the draft exactly once. */
  handoff?: MeetingHandoff | null
  /** Called after the handoff was applied or declined, so it cannot repeat. */
  onHandoffDone?: () => void
  /** Send a handoff the user asked for at the end of a meeting. */
  onAutoSend?: (text: string, attachment: { id: string; name: string; kind: 'file'; path: string }) => void
  /** Run the real context compaction; `/compact [instructions]` lands here. */
  onCompact?: (instructions?: string) => void
  /** `/new`: start a fresh conversation with the same runtime and model. */
  onNewSession?: () => void
  /** `/export`: open the export dialog for the open conversation. */
  onExport?: () => void
}) {
  const { t } = useI18n()
  const enabled = sample || live !== null
  // Enter or Ctrl/Cmd+Enter sends — the reader picks in settings. Read here, in
  // the composer, so the setting takes effect in an already-open conversation.
  const [sendShortcut] = useSendShortcut()
  // Drafts and the picker drawers are composer state, not page state: typing a
  // character or opening the + menu must not re-render the transcript, header,
  // rail and minimap around it.
  const { text, attachments, setText, setAttachments } = useComposerDrafts({
    draftKey,
    sample,
    fallbackText: sample ? sampleChat.composerDraft : '',
    fallbackAttachments: sample ? sampleChat.attachments : EMPTY_ATTACHMENTS,
  })
  const [mentionOpen, setMentionOpen] = useState(false)
  const [attachmentOpen, setAttachmentOpen] = useState(false)
  // One action button serves both jobs. A draft always wins: typing while a
  // turn streams queues the message, and the stop action appears only once the
  // field is empty. That keeps "send" and "stop" from ever competing for the
  // same click.
  const hasDraft = Boolean(text.trim())
  const liveRunning = live !== null && live.running
  const liveBusy = liveRunning || Boolean(live?.compacting)
  const stopMode = liveRunning && !hasDraft
  const [mentionHits, setMentionHits] = useState<MentionHit[]>([])
  const [mentionMode, setMentionMode] = useState<MentionMode>('all')
  /** Keyboard cursor: arrows move it, Tab/Enter accept it, the wheel scrolls. */
  const [mentionIndex, setMentionIndex] = useState(0)
  const textareaRef = useRef<HTMLTextAreaElement>(null)
  const mirrorRef = useRef<HTMLDivElement>(null)
  /** The draft laid out at the field's width; only its height is read. */
  const sizerRef = useRef<HTMLDivElement>(null)
  const mentionListRef = useRef<HTMLDivElement>(null)
  const attachmentDrawerRef = useRef<HTMLDivElement>(null)
  const composerPlusRef = useRef<HTMLButtonElement>(null)
  /** Where the caret must land after React rewrites the draft. */
  const caretTarget = useRef<number | null>(null)
  /** Last caret/selection in the textarea; right-clicking the thread blurs it. */
  const selectionRef = useRef({ start: text.length, end: text.length })
  const rememberSelection = () => {
    const field = textareaRef.current
    if (!field) return
    const start = field.selectionStart ?? field.value.length
    const end = field.selectionEnd ?? start
    selectionRef.current = { start, end }
  }
  const imageHover = useImageHoverPreview()
  /** Last paste event's files, so a duplicated paste event cannot add twice. */
  const pasteGuardRef = useRef<{ key: string; at: number } | null>(null)

  // Sending clears the chips, and a chip that is gone never reports
  // `mouseleave`; without this the preview would stay on screen describing an
  // attachment that is no longer in the composer.
  useEffect(() => {
    imageHover.hide()
  }, [attachments, imageHover.hide])

  // The "+" drawer is a popover: pressing anywhere outside it (or on the button
  // that opened it) dismisses it. Both pointerdown and mousedown are watched in
  // the capture phase because WebView2 does not always deliver pointer events
  // for every target, and composedPath covers reparented nodes.
  useEffect(() => {
    if (!attachmentOpen) return
    const onOutside = (event: Event) => {
      const node = event.target as Node | null
      if (!node) return
      const path = typeof event.composedPath === 'function' ? event.composedPath() : []
      const drawer = attachmentDrawerRef.current
      const plus = composerPlusRef.current
      if (drawer && (drawer.contains(node) || path.includes(drawer))) return
      if (plus && (plus.contains(node) || path.includes(plus))) return
      setAttachmentOpen(false)
    }
    document.addEventListener('pointerdown', onOutside, true)
    document.addEventListener('mousedown', onOutside, true)
    return () => {
      document.removeEventListener('pointerdown', onOutside, true)
      document.removeEventListener('mousedown', onOutside, true)
    }
  }, [attachmentOpen, setAttachmentOpen])

  // A chip is just `@name` inside the draft; the catalogue decides which names
  // count. When two runtimes ship the same name, the running one wins.
  const skillPaths = useMemo(() => {
    const map = new Map<string, string>()
    const preferred = new Set<string>()
    for (const skill of skills) {
      if (skill.state === 'broken') continue
      if (skill.runtimeId === runtimeId) {
        map.set(skill.name, skill.path)
        preferred.add(skill.name)
      } else if (!preferred.has(skill.name) && !map.has(skill.name)) {
        map.set(skill.name, skill.path)
      }
    }
    return map
  }, [skills, runtimeId])
  const pathOf = useCallback((name: string) => skillPaths.get(name), [skillPaths])
  const shown = enabled ? text : ''
  // One scan of the draft per keystroke; the mirror and sizer share the result.
  const draftRanges = useMemo(() => skillRanges(shown, pathOf), [shown, pathOf])
  const attachmentAliases = useMemo(
    () => attachments.map((attachment) => attachment.alias).filter((alias): alias is string => Boolean(alias)),
    [attachments],
  )

  // A queued message handed back for editing lands in the field, caret at the
  // end, ready to be re-sent. Keyed by the handoff id so re-renders do not keep
  // overwriting whatever the reader has typed since.
  useEffect(() => {
    if (!draftRequest) return
    setText(draftRequest.text)
    // Bring the queued message's attachments back with it. Inline skills live
    // in the text itself; only file/dir refs become chips again.
    setAttachments(
      (draftRequest.refs ?? [])
        .filter((ref) => ref.kind !== 'skill' && ref.path)
        .map((ref) => ({
          id: `picked:${ref.path}`,
          name: ref.path.split(/[\\/]/).pop() || ref.path,
          kind: ref.kind,
          path: ref.path,
          alias: ref.label?.startsWith('[') && ref.label.endsWith(']') ? ref.label : undefined,
        })),
    )
    caretTarget.current = draftRequest.text.length
  }, [draftRequest])

  useEffect(() => {
    if (!insertRequest) return
    const max = text.length
    let { start, end } = selectionRef.current
    if (!Number.isFinite(start) || start < 0) start = max
    if (!Number.isFinite(end) || end < start) end = start
    start = Math.min(start, max)
    end = Math.min(end, max)
    const inserted = insertRequest.text
    setText(text.slice(0, start) + inserted + text.slice(end))
    const caret = start + inserted.length
    caretTarget.current = caret
    selectionRef.current = { start: caret, end: caret }
    textareaRef.current?.focus()
    // Keyed on the request id: re-renders while the text changes must not insert
    // the same selected passage twice.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [insertRequest])

  // A meeting handed over from its page fills the draft and attaches the
  // snapshot. It never sends: the reader still has to press the button. A
  // draft they were already writing is left exactly as it is — replacing it
  // would throw their text away, and appending would produce a message they
  // never wrote — and they are told the outline is waiting instead.
  useEffect(() => {
    if (!handoff) return
    const next = handoffDraft(handoff, { text, attachments })
    if (next.apply) {
      if (handoff.auto && onAutoSend) {
        // Asked for at the end of the meeting: the press that started the
        // handoff is the consent the composer would otherwise ask for, so the
        // turn goes out without a second one.
        onAutoSend(next.text, {
          id: next.attachment.id,
          name: next.attachment.name,
          kind: 'file',
          path: next.attachment.path,
        })
      } else {
        setText(next.text)
        setAttachments([next.attachment])
        caretTarget.current = next.text.length
      }
    } else {
      onNotice(t('chat.handoffBusy'))
    }
    onHandoffDone?.()
  }, [handoff])

  // React rewrites the textarea value, which parks the caret at the end.
  // A pick must leave it right after the inserted chip instead.
  useLayoutEffect(() => {
    const target = caretTarget.current
    if (target === null) return
    caretTarget.current = null
    const field = textareaRef.current
    if (!field) return
    field.focus()
    field.setSelectionRange(target, target)
    selectionRef.current = { start: target, end: target }
  }, [text])

  // Keep the highlighted row inside the popover. A 60-row skill list would
  // otherwise scroll the cursor out of view while arrowing through it.
  useEffect(() => {
    if (!mentionOpen) return
    const active = mentionListRef.current?.querySelector<HTMLElement>('[aria-selected="true"]')
    active?.scrollIntoView?.({ block: 'nearest' })
  }, [mentionOpen, mentionIndex, mentionHits])
  // Which agent the picker shows. Choosing a model clears it: the control's
  // value has to be one of its own options, and the two groups overlap in the
  // runtime+model they name.

  // The references the user actually attached become the turn's context.
  // Inline skills are parsed out of the draft: the chip is only a decoration
  // over the `@name` that already lives in the text. Sample rows have no path,
  // so they never reach the host.
  const refs = (value: string): ContextRef[] => {
    const out: ContextRef[] = []
    const seen = new Set<string>()
    for (const range of skillRanges(value, pathOf)) {
      if (seen.has(range.path)) continue
      seen.add(range.path)
      out.push({ kind: 'skill', path: range.path, label: range.name })
    }
    for (const attachment of attachments) {
      if (!attachment.path || attachment.kind === 'skill' || seen.has(attachment.path)) continue
      seen.add(attachment.path)
      out.push({
        kind: attachment.kind,
        path: attachment.path,
        ...(attachment.alias ? { label: attachment.alias } : {}),
      })
    }
    return out
  }

  const submit = (event?: FormEvent) => {
    event?.preventDefault()
    const draft = sanitizeComposerText(text)
    // A leading `/` is a command, not a prompt. Commands are intercepted before
    // the turn path so `/compact` triggers the runtime's real compaction (and
    // shows its status card) instead of asking the model to interpret the word.
    const slash = /^\/([a-zA-Z][\w-]*)(?:\s+([\s\S]*))?$/.exec(draft.trim())
    if (slash && SLASH_COMMANDS.some((command) => command.name === slash[1].toLowerCase())) {
      if (sample) {
        onNotice(t('chat.notice.send'))
        return
      }
      const name = slash[1].toLowerCase()
      const rest = (slash[2] ?? '').trim()
      setText('')
      setAttachments([])
      caretTarget.current = 0
      closeMentions()
      if (name === 'compact') {
        if (runtimeId && runtimeId !== 'pi') {
          onNotice(t('chat.cmd.compactUnsupported'))
          return
        }
        onCompact?.(rest || undefined)
      } else if (name === 'new') {
        onNewSession?.()
      } else if (name === 'stop') {
        if (live?.running) live.onStop()
        else onNotice(t('chat.cmd.idle'))
      } else if (name === 'export') {
        onExport?.()
      }
      return
    }
    if (sample) {
      onNotice(t('chat.notice.send'))
      return
    }
    if (!live || !draft.trim()) return
    // A turn that is still streaming, or a context compaction that is still
    // running, does not refuse the message: it goes to the queue above the
    // field, where the reader can send it into the live run, edit it, or
    // withdraw it before it is ever sent. The queue drains as soon as the
    // compaction finishes, so the message is not lost or thrown at a context
    // that is being rewritten.
    if (live.running || live.compacting) {
      live.onQueue(draft, refs(draft))
    } else {
      live.onSend(draft, refs(draft))
    }
    setText('')
    // The chips were the turn's context, and that turn has been handed to the
    // host: leaving them above an empty field reads as "these will go with the
    // next message too", which is not what happened. The transcript keeps the
    // record (each user message prints its own chips) and the rail lists them.
    setAttachments([])
    caretTarget.current = 0
    closeMentions()
  }

  // `@` at the end of the draft opens the picker; everything after it is the
  // query, so typing `@src/ma` narrows the list without leaving the field.
  const atQuery = (value: string): string | null => {
    const match = /(?:^|\s)@([^\s]*)$/.exec(value)
    return match ? match[1] : null
  }

  // `/` is the skill palette. It only triggers at a word boundary, so a path
  // like `src/main.rs` or a date like `11/16` is left alone.
  const slashQuery = (value: string): string | null => {
    const match = /(?:^|\s)\/([^\s]*)$/.exec(value)
    return match ? match[1] : null
  }

  /** Every usable skill the catalog discovered. Nothing is hidden behind a
   *  runtime filter or a hard cap: the typed query narrows the list, and the
   *  running runtime's skills sort first so the common case stays on top. */
  const skillHits = (query: string): MentionHit[] =>
    skills
      .filter(
        (skill) =>
          skill.state !== 'broken' &&
          `${skill.name} ${skill.description} ${skill.runtimeId}`.toLowerCase().includes(query.toLowerCase()),
      )
      .sort((left, right) => {
        const leftRank = left.runtimeId === runtimeId ? 0 : 1
        const rightRank = right.runtimeId === runtimeId ? 0 : 1
        return leftRank - rightRank || left.name.localeCompare(right.name)
      })
      .map((skill) => ({
        id: `skill:${skill.path}`,
        name: skill.name,
        kind: 'skill' as const,
        path: skill.path,
        detail: `${skill.runtimeId} · Skill`,
        bytes: 0,
      }))

  /**
   * The commands `/` offers before any skill.
   *
   * Skills are the runtime's add-ons; these are the operations of the
   * conversation itself (compact, new, stop, export). They lead the list
   * because `/compact` is the one a reader types most and it must not be buried
   * under dozens of skill names.
   */
  const commandHits = (query: string): MentionHit[] =>
    SLASH_COMMANDS.filter((command) => {
      if (command.whileRunning && !live?.running) return false
      // Only pi exposes a context rewrite; offering `/compact` on a runtime
      // that has none would fold this page's ledger while the model kept the
      // whole conversation — the exact lie the compaction work was meant to
      // remove.
      if (command.name === 'compact' && runtimeId && runtimeId !== 'pi') return false
      const haystack = `${command.name} ${t(command.labelKey)} ${t(command.descKey)}`.toLowerCase()
      return haystack.includes(query.toLowerCase())
    }).map((command) => ({
      id: `command:${command.name}`,
      name: command.name,
      kind: 'command' as const,
      path: command.args ? `/${command.name} ${command.args}` : `/${command.name}`,
      detail: t(command.descKey),
      bytes: 0,
    }))

  const closeMentions = () => {
    setMentionOpen(false)
    setMentionHits([])
    setMentionMode('all')
    setMentionIndex(0)
  }

  const refreshMentions = (value: string, mode: MentionMode = 'all') => {
    const query = mode === 'slash' ? slashQuery(value) : atQuery(value)
    const open = mode === 'slash' ? query !== null : query !== null || value.endsWith('@')
    if (!open) {
      closeMentions()
      return
    }
    setMentionOpen(true)
    setMentionMode(mode)
    const matchedSkills = skillHits(query ?? '')
    // `/` opens with the conversation's own commands, then the runtime's
    // skills. `@` stays skills-and-files: a command is not something to attach.
    if (mode === 'slash') {
      setMentionHits([...commandHits(query ?? ''), ...matchedSkills])
      setMentionIndex(0)
      return
    }
    // `@` from the drawer and `/` are skill-only; only a plain `@` asks the
    // host for project files.
    if (mode !== 'all' || !onMention) {
      setMentionHits(matchedSkills)
      setMentionIndex(0)
      return
    }
    void onMention(query ?? '')
      .then((files) => {
        setMentionHits([
          ...matchedSkills,
          ...files.map<MentionHit>((file) => ({
            id: file.path,
            name: file.relative,
            kind: file.kind,
            path: file.path,
            detail: file.kind,
            bytes: file.bytes,
          })),
        ])
        setMentionIndex(0)
      })
      .catch(() => {
        setMentionHits(matchedSkills)
        setMentionIndex(0)
      })
  }

  /** The drawer's Skill entry: put `@` in the draft and show only skills. */
  const addSkill = () => {
    if (!enabled || sample) return
    const next = `${text}${text && !text.endsWith(' ') ? ' ' : ''}@`
    setText(next)
    setAttachmentOpen(false)
    refreshMentions(next, 'skill')
    textareaRef.current?.focus()
  }

  /**
   * Adds picked paths as context chips and inserts their display tokens into
   * the draft (`[图片1]`, `[文件1]`). The token is what the reader can mention
   * in prose; the host resolves its attachment to the real path for the agent.
   */
  const attachPicked = (paths: string[], kind: 'file' | 'dir') => {
    if (paths.length === 0) return
    const next = [...attachments]
    const tokens: string[] = []
    for (const path of paths) {
      const name = path.replace(/[\\/]+$/, '').split(/[\\/]/).pop() || path
      const index = next.findIndex((item) => item.path === path)
      if (index >= 0) {
        // Re-picking a path must not create a second chip or token, and must
        // not drop the size a mention already knew about.
        const existing = next[index]
        if (!existing.alias) {
          const alias = nextAttachmentAlias({ name, kind, path }, next, language)
          next[index] = { ...existing, alias }
          tokens.push(alias)
        } else {
          next[index] = { ...existing, name, kind, path }
        }
        continue
      }
      const base = { id: `picked:${path}`, name, kind, path }
      const alias = nextAttachmentAlias(base, next, language)
      next.push({ ...base, alias })
      tokens.push(alias)
    }
    setAttachments(next)
    if (tokens.length > 0) {
      const field = textareaRef.current
      const focused = field && document.activeElement === field
      const start = focused ? field.selectionStart ?? text.length : text.length
      const end = focused ? field.selectionEnd ?? start : start
      const inserted = insertAttachmentTokens(text, start, end, tokens)
      setText(inserted.value)
      caretTarget.current = inserted.caret
    }
  }

  /**
   * A picture on the clipboard becomes an attachment.
   *
   * Pasting a screenshot is the shortest path there is, and the composer had no
   * answer for it: the clipboard handed over a file the page could neither name
   * nor give a path, so nothing happened at all. The bytes go to the host, which
   * writes them once and answers with a path — the same chip a picked file gets,
   * preview included. Pasting text is untouched.
   */
  const pasteImages = async (event: ClipboardEvent) => {
    if (!enabled || sample) return
    const files = pastedImageFiles(
      Array.from(event.clipboardData?.items ?? []).map((item) => ({
        kind: item.kind,
        type: item.type,
        getAsFile: () => item.getAsFile(),
      })),
    )
    if (files.length === 0) return
    // Only now is the paste ours: with no picture the field keeps the text.
    event.preventDefault()
    const now = Date.now()
    const signature = pasteSignature(files)
    const last = pasteGuardRef.current
    // Some macOS webviews dispatch the same clipboard paste twice. Ignore the
    // echo of a paste we just handled; a deliberate second paste after the
    // window still goes through.
    if (last && last.key === signature && now - last.at < 400) return
    pasteGuardRef.current = { key: signature, at: now }
    try {
      const paths = await savePastedImages(files)
      attachPicked(paths, 'file')
      onNotice(t('chat.notice.pastedImage', { count: paths.length }))
      textareaRef.current?.focus()
    } catch (cause) {
      pasteGuardRef.current = null
      onNotice(cause instanceof Error ? cause.message : String(cause))
    }
  }

  /** The drawer's file entry: native multi-select picker, then attach them all. */
  const addFilesFromPicker = async () => {
    setAttachmentOpen(false)
    try {
      const picked = await pickWorkspaceFiles()
      if (picked.length > 0) {
        attachPicked(picked, 'file')
        textareaRef.current?.focus()
      }
    } catch (cause) {
      onNotice(cause instanceof Error ? cause.message : String(cause))
    }
  }

  /** The drawer's directory entry: attach a whole folder as context. */
  const addDirFromPicker = async () => {
    setAttachmentOpen(false)
    try {
      const picked = await pickWorkspace()
      if (picked) {
        attachPicked([picked], 'dir')
        textareaRef.current?.focus()
      }
    } catch (cause) {
      onNotice(cause instanceof Error ? cause.message : String(cause))
    }
  }

  /**
   * A skill becomes inline text (`@name `), not an attachment chip: it has to
   * sit where the caret was and read as part of the sentence. Files keep the
   * chip above the field, because a path is not something you type into prose.
   */
  const acceptHit = (hit: MentionHit) => {
    if (hit.kind === 'command') {
      // Insert the command with its argument hint when it takes one. A command
      // that needs no arguments is inserted bare, so the next Enter runs it.
      const spec = SLASH_COMMANDS.find((command) => command.name === hit.name)
      const inserted = spec?.args ? `/${hit.name} ` : `/${hit.name}`
      const next = text.replace(/\/[^\s]*$/, inserted)
      setText(next)
      caretTarget.current = next.length
      closeMentions()
      textareaRef.current?.focus()
      return
    }
    if (hit.kind === 'skill') {
      const { value, caret } = insertSkill(
        text,
        hit.name,
        mentionMode === 'slash' ? 'slash' : 'at',
      )
      setText(value)
      caretTarget.current = caret
      closeMentions()
      return
    }
    const base: Attachment = {
      id: hit.id,
      name: hit.name,
      kind: hit.kind,
      path: hit.path,
      size: hit.bytes ? `${Math.max(1, Math.round(hit.bytes / 1024))} KB` : undefined,
    }
    const existing = attachments.find((item) => item.path === hit.path)
    const alias = existing?.alias ?? nextAttachmentAlias(base, attachments, language)
    const chip = { ...base, alias }
    setAttachments([...attachments.filter((item) => item.path !== hit.path), chip])
    const match = /@[^\s]*$/.exec(text)
    const start = match ? match.index : text.length
    const end = match ? start + match[0].length : text.length
    const inserted = insertAttachmentTokens(text, start, end, [alias])
    setText(inserted.value)
    caretTarget.current = inserted.caret
    closeMentions()
    textareaRef.current?.focus()
  }

  const onKeyDown = (event: KeyboardEvent<HTMLTextAreaElement>) => {
    // IME is sacred: while a candidate window is open, Enter belongs to the
    // input method, not to us. Chinese/Japanese users would otherwise send a
    // half-finished word.
    const composing = event.nativeEvent.isComposing || event.keyCode === 229
    const modifier = event.metaKey || event.ctrlKey
    const paletteOpen = mentionOpen && !sample && mentionHits.length > 0
    // A draft that already spells a whole command runs it: `/compact` + Enter
    // is how a reader who knows the command types it, and accepting the row
    // into the same text would leave them pressing Enter a second time.
    const exactCommand = SLASH_COMMANDS.some((command) => `/${command.name}` === text.trim())
    const wantsSend =
      !composing &&
      (!paletteOpen || exactCommand) &&
      event.key === 'Enter' &&
      (sendShortcut === 'enter' ? !modifier && !event.shiftKey : modifier)
    if (wantsSend) {
      event.preventDefault()
      submit()
      return
    }
    if (mentionOpen && !sample && mentionHits.length > 0) {
      const last = mentionHits.length - 1
      if (event.key === 'ArrowDown') {
        event.preventDefault()
        setMentionIndex((index) => (index >= last ? 0 : index + 1))
        return
      }
      if (event.key === 'ArrowUp') {
        event.preventDefault()
        setMentionIndex((index) => (index <= 0 ? last : index - 1))
        return
      }
      // Tab is the requested acceptance key. Enter does the same while the list
      // is open, so the palette never eats a newline the reader wanted.
      if (event.key === 'Tab' || event.key === 'Enter') {
        event.preventDefault()
        acceptHit(mentionHits[Math.min(mentionIndex, last)])
        return
      }
    }
    // A chip is one unit: Backspace inside or right after it removes the whole
    // `@name`, never a character of it. The textarea stays the single source of
    // truth, so this can never desync the mirror layer.
    if (!sample && (event.key === 'Backspace' || event.key === 'Delete')) {
      const field = textareaRef.current
      if (field && field.selectionStart === field.selectionEnd) {
        const hit = skillAtCaret(
          text,
          draftRanges,
          field.selectionStart,
          event.key === 'Backspace' ? 'back' : 'forward',
        )
        if (hit) {
          event.preventDefault()
          const next = withoutRange(text, hit)
          setText(next.value)
          caretTarget.current = next.caret
          return
        }
      }
    }
    if (event.key === 'Escape') {
      setMentionOpen(false)
      setAttachmentOpen(false)
      closeMentions()
    }
  }


  // Two lines to start, then the box follows the draft up to the cap the
  // stylesheet sets. Heights are pixels so the transition can animate them.
  useAutoGrow(textareaRef, sizerRef, shown, onGrow)
  const selectedModel = live?.model ? modelKey(live.model) : ''

  // The model list is the same one the native select grouped: saved agents that
  // bind an enabled model first, then every enabled model. `agent:` values keep
  // the persona binding the picker used to carry.
  const usableAgents = live
    ? live.agents.filter((agent) =>
        live.models.some(
          (choice) => choice.runtimeId === agent.runtimeId && choice.modelId === agent.modelId,
        ),
      )
    : []
  const modelGroups: MenuGroup[] = sample
    ? [{ options: [{ value: sampleChat.model, label: sampleChat.model }] }]
    : live && live.models.length > 0
      ? [
          ...(usableAgents.length > 0
            ? [
                {
                  label: t('chat.composer.agents'),
                  options: usableAgents.map((agent) => {
                    // An unrenamed built-in agent is the product speaking: keep
                    // the fixed "Default agent" label and Anvil mark. Once the
                    // user renames it, its own name and avatar take over.
                    const stock = agent.isDefault && (agent.name === 'Default Agent' || agent.name === 'Anvil')
                    return {
                      value: `agent:${agent.id}`,
                      label: stock ? t('chat.composer.defaultAgent') : agent.name,
                      avatar: stock ? 'anvil' : agent.avatar || '',
                      detail: `${agent.runtimeId} · ${agent.modelId}`,
                    }
                  }),
                },
              ]
            : []),
          {
            label: t('chat.composer.models'),
            options: live.models.map((choice) => ({
              value: modelKey(choice),
              label: `${choice.runtimeId} · ${choice.modelId}`,
              detail: choice.displayName,
            })),
          },
        ]
      : [
          {
            options: [
              {
                value: '',
                // The picker speaks for the picker: a short "no model selected"
                // belongs on the control, not the enable-it-elsewhere sentence.
                label: t('chat.model.none'),
                disabled: true,
              },
            ],
          },
        ]
  const modelValue = sample
    ? sampleChat.model
    : pickedAgent
      ? `agent:${pickedAgent}`
      : selectedModel
  const pickModel = (value: string) => {
    if (value.startsWith('agent:')) {
      const agent = live?.agents.find((item) => item.id === value.slice(6))
      const choice = agent
        ? live?.models.find(
            (item) => item.runtimeId === agent.runtimeId && item.modelId === agent.modelId,
          )
        : undefined
      if (!agent || !choice) return
      setPickedAgent(agent.id)
      live?.onModel(choice)
      return
    }
    setPickedAgent('')
    const choice = live?.models.find((item) => modelKey(item) === value)
    if (choice) live?.onModel(choice)
  }

  // The bound model decides which rungs exist: `xhigh` and `max` are opt-in in
  // pi, and offering one a model never declared is a menu entry that always
  // fails. With no model chosen yet the full ladder is shown.
  const thinkingLevels = sample
    ? THINKING_LEVELS
    : supportedThinkingLevels(live?.model?.thinkingLevels)
  const thinkingGroups: MenuGroup[] = [
    { options: thinkingLevels.map((level) => ({ value: level, label: THINKING_LABELS[level] })) },
  ]
  const thinkingValue = sample ? sampleChat.thinkingLevel : thinking
  const permissionGroups: MenuGroup[] = [
    {
      options: [
        { value: 'readonly', label: t('chat.composer.permission.readonly') },
        { value: 'medium', label: t('chat.composer.permission.medium') },
        { value: 'high', label: t('chat.composer.permission.high') },
        { value: 'full', label: t('chat.composer.permission.full'), danger: true },
      ],
    },
  ]

  return (
    <div className="chat-composer-wrap">
      {showWorkspace || !sample ? (
        <div className="chat-composer-project-row">
          {showWorkspace ? (
            <span className="chat-project-chip">
              <button
                type="button"
                className="chat-project-trigger"
                data-testid="chat-project-trigger"
                aria-haspopup="dialog"
                disabled={!enabled}
                title={enabled ? t('chat.composer.project.change') : t('chat.action.unavailable')}
                onClick={(event) => onProject(event.currentTarget)}
              >
                <Icon name="folder" size={12} />
                <span>{sample ? sampleChat.project : workspaceLabel || t('chat.composer.project.none')}</span>
                <Icon name="chevDown" size={11} />
              </button>
              {sample ? null : (
                // Detaching is a reference, not a deletion: the folder keeps
                // everything in it and the chat simply becomes a personal one.
                <button
                  type="button"
                  className="chat-project-detach"
                  data-testid="chat-project-detach"
                  disabled={!enabled || Boolean(live?.running)}
                  aria-label={t('chat.composer.project.detach')}
                  title={`${t('chat.composer.project.detach')} · ${t('chat.composer.project.detachDesc')}`}
                  onClick={onDetachProject}
                >
                  <Icon name="x" size={11} />
                </button>
              )}
            </span>
          ) : null}
          <ProjectAsideSlot />
        </div>
      ) : null}
      <QueueAsideSlot />
      <form
        className={`chat-composer${live?.running ? ' is-working' : ''}`}
        data-testid="chat-composer-form"
        data-working={live?.running ? 'true' : 'false'}
        onSubmit={submit}
        aria-label={t('chat.composer.placeholder')}
        onMouseDown={(event) => {
          // Blank strips inside the card (between the chips and the toolbar,
          // beside the field) are not controls. Clicking them used to focus the
          // page itself, so the next arrow key raised the page focus outline
          // instead of moving the caret. Put focus in the field instead.
          if (event.button !== 0 || !enabled) return
          const target = event.target as HTMLElement | null
          if (!target) return
          if (target.closest('button, a, input, select, textarea, [role="option"], [role="menuitem"]')) {
            return
          }
          event.preventDefault()
          const field = textareaRef.current
          if (!field) return
          field.focus()
          const end = field.value.length
          field.setSelectionRange(end, end)
          selectionRef.current = { start: end, end }
        }}
      >
        <div className="chat-composer-field">
          {/* Paints the skill blocks behind the real characters. The textarea
              above keeps every native editing behaviour (caret, selection, IME)
              and the block adds no padding, so both layers wrap identically. */}
          <div className="chat-composer-mirror" aria-hidden="true" ref={mirrorRef}>
            <InlineDraft
              text={shown}
              pathOf={pathOf}
              attachmentAliases={attachmentAliases}
              ranges={draftRanges}
            />
          </div>
          {/* The same draft, laid out at the field's width, only to be measured:
              the field's own `scrollHeight` could never report a shrink. */}
          <div className="chat-composer-sizer" aria-hidden="true" ref={sizerRef}>
            <InlineDraft
              text={shown}
              pathOf={pathOf}
              attachmentAliases={attachmentAliases}
              ranges={draftRanges}
            />
          </div>
          <textarea
            ref={textareaRef}
            data-testid="chat-composer"
            rows={2}
            value={shown}
            disabled={!enabled}
            placeholder={enabled ? t('chat.composer.placeholder') : t('chat.composer.normalPlaceholder')}
            aria-label={t('chat.composer.placeholder')}
            aria-expanded={mentionOpen}
            aria-controls={mentionOpen ? 'chat-mention-list' : undefined}
            aria-activedescendant={
              mentionOpen && !sample && mentionHits.length > 0
                ? `chat-mention-${mentionIndex}`
                : undefined
            }
            onPaste={(event) => {
              // React's clipboard event carries the same clipboardData.
              void pasteImages(event.nativeEvent)
              if (!enabled) return
              const clipboard = event.clipboardData
              if (!clipboard) return
              // A picture paste is owned by pasteImages (which prevented the
              // default already); text pasting containing a control character
              // is cleaned here so it never reaches state or the DOM.
              const items = Array.from(clipboard.items ?? [])
              if (items.some((item) => item.kind === 'file')) return
              const raw = clipboard.getData('text/plain')
              const clean = sanitizeComposerText(raw)
              if (!raw || clean === raw) return
              event.preventDefault()
              const field = event.currentTarget
              const start = field.selectionStart ?? text.length
              const end = field.selectionEnd ?? start
              const next = `${text.slice(0, start)}${clean}${text.slice(end)}`
              setText(next)
              const caret = start + clean.length
              caretTarget.current = caret
              selectionRef.current = { start: caret, end: caret }
              if (sample) {
                setMentionOpen(next.endsWith('@'))
              } else {
                refreshMentions(
                  next,
                  slashQuery(next) !== null ? 'slash' : mentionMode === 'skill' ? 'skill' : 'all',
                )
              }
            }}
            onChange={(event) => {
              if (!enabled) return
              const raw = event.target.value
              const edit = sanitizeComposerEdit(
                raw,
                event.target.selectionStart,
                event.target.selectionEnd,
              )
              const value = edit.value
              if (!sample) {
                // A chip must not be renameable: an edit that lands inside
                // `@name` would silently point the turn at another skill. Put
                // the untouched draft back and park the caret on the block.
                const blocked = chipEditPosition(text, value, draftRanges)
                if (blocked !== null) {
                  event.target.value = text
                  event.target.setSelectionRange(blocked, blocked)
                  return
                }
              }
              if (edit.changed) {
                // A cleaned control character shifts the caret left by as many
                // characters as were removed before it. Restore it through the
                // existing caret target only for cleaned edits; ordinary typing
                // keeps its native selection without an extra focus call.
                caretTarget.current = edit.start
                selectionRef.current = { start: edit.start, end: edit.end }
              }
              setText(value)
              if (sample) {
                setMentionOpen(value.endsWith('@'))
                return
              }
              // A trailing `/word` is the skill palette; otherwise keep the
              // skill-only scope the drawer set until a selection clears it.
              const slash = slashQuery(value) !== null
              refreshMentions(value, slash ? 'slash' : mentionMode === 'skill' ? 'skill' : 'all')
            }}
            onScroll={(event) => {
              // The mirror only paints: it has to follow the field's scroll.
              if (mirrorRef.current) mirrorRef.current.scrollTop = event.currentTarget.scrollTop
            }}
            onSelect={rememberSelection}
            onKeyUp={rememberSelection}
            onClick={rememberSelection}
            onBlur={rememberSelection}
            onKeyDown={onKeyDown}
          />
        </div>
        {attachments.length > 0 ? (
          <div className="chat-composer-attachments" data-testid="chat-attachments" aria-live="polite">
            {attachments.map((attachment) => (
              <span
                key={attachment.id}
                className={`chat-attachment${attachment.kind === 'skill' ? ' is-skill' : ''}`}
                onMouseEnter={(event) => imageHover.show(attachment, event.currentTarget)}
                onMouseLeave={imageHover.hide}
              >
                <Icon
                  name={attachment.kind === 'skill' ? 'puzzle' : attachment.kind === 'dir' ? 'folder' : 'file'}
                  size={12}
                />
                <b>{attachment.alias ?? attachment.name}</b>
                <small>{attachment.kind === 'skill' ? 'Skill' : attachment.alias ? attachment.name : attachment.size}</small>
                <button
                  type="button"
                  aria-label={t('chat.composer.remove', { name: attachment.name })}
                  onClick={() => {
                    setAttachments(attachments.filter((item) => item.id !== attachment.id))
                    if (attachment.alias) {
                      setText((current) => removeAttachmentToken(current, attachment.alias!))
                    }
                    onNotice(t('chat.notice.attachment'))
                  }}
                >
                  <Icon name="x" size={11} />
                </button>
              </span>
            ))}
          </div>
        ) : null}
        {imageHover.hover ? (
          <span
            className="chat-image-hover"
            style={{ left: `${imageHover.hover.left}px`, top: `${imageHover.hover.top}px` }}
            data-placement={imageHover.hover.placement}
            data-testid="attachment-image-preview"
            aria-hidden="true"
          >
            <img src={imageHover.hover.src} alt="" />
          </span>
        ) : null}
        {mentionOpen && !sample ? (
          <div
            id="chat-mention-list"
            ref={mentionListRef}
            className="chat-mention-list"
            role="listbox"
            data-mode={mentionMode}
            aria-label={
              mentionMode === 'slash' ? t('chat.composer.commandPicker') : t('chat.composer.mention')
            }
            onWheel={(event) => event.stopPropagation()}
          >
            <div className="chat-pick-head">
              <Icon name={mentionMode === 'slash' ? 'terminal' : 'sparkle'} size={13} />
              <b>
                {mentionMode === 'slash'
                  ? t('chat.composer.commandPicker')
                  : t('chat.composer.mention')}
              </b>
              <span className="chat-pick-hint">{t('chat.composer.pickerHint')}</span>
            </div>
            {mentionHits.length === 0 ? (
              <span className="chat-mention-empty" data-testid="chat-mention-empty">
                {mentionMode === 'slash'
                  ? t('chat.composer.commandEmpty')
                  : t('chat.composer.mentionEmpty')}
              </span>
            ) : (
              <div className="chat-pick-items">
                {mentionHits.map((hit, index) => (
                  <button
                    key={hit.id}
                    id={`chat-mention-${index}`}
                    type="button"
                    role="option"
                    aria-selected={index === mentionIndex}
                    className={index === mentionIndex ? 'is-active' : undefined}
                    data-testid="chat-mention-entry"
                    data-mention-kind={hit.kind}
                    onMouseEnter={() => setMentionIndex(index)}
                    onClick={() => acceptHit(hit)}
                  >
                    <span className={`chat-pick-icon is-${hit.kind}`}>
                      <Icon
                        name={
                          hit.kind === 'command'
                            ? 'terminal'
                            : hit.kind === 'skill'
                              ? 'puzzle'
                              : hit.kind === 'dir'
                                ? 'folder'
                                : 'file'
                        }
                        size={13}
                      />
                    </span>
                    <span className="chat-mention-name">
                      {hit.kind === 'command' ? `/${hit.name}` : hit.name}
                    </span>
                    <small>{hit.detail}</small>
                  </button>
                ))}
              </div>
            )}
          </div>
        ) : null}
        {mentionOpen && sample ? (
          <div className="chat-mention-list" role="listbox" aria-label={t('chat.composer.mention')}>
            {[sampleChat.attachments[0].name, sampleChat.agent].map((name) => (
              <button
                key={name}
                type="button"
                role="option"
                aria-selected="false"
                onClick={() => {
                  setText((current) => current.replace(/@$/, `@${name} `))
                  setMentionOpen(false)
                  onNotice(t('chat.notice.mention'))
                }}
              >
                {name}
              </button>
            ))}
          </div>
        ) : null}
        {attachmentOpen ? (
          <div
            ref={attachmentDrawerRef}
            className="chat-attachment-drawer"
            role="menu"
            aria-label={t('chat.composer.addContext')}
            data-testid="chat-attachment-drawer"
          >
            <div className="chat-pick-head">
              <Icon name="plus" size={13} />
              <b>{t('chat.composer.addContext')}</b>
            </div>
            <div className="chat-attachment-group">
              <div className="chat-pick-group-label">{t('chat.composer.attachLocal')}</div>
              <button
                type="button"
                role="menuitem"
                data-testid="chat-add-file"
                disabled={!enabled || sample}
                title={sample ? t('chat.action.unavailable') : t('chat.composer.chooseFilesDesc')}
                onClick={() => void addFilesFromPicker()}
              >
                <span className="chat-pick-icon is-file"><Icon name="file" size={14} /></span>
                <span>
                  <b>{t('chat.composer.chooseFiles')}</b>
                  <small>{t('chat.composer.chooseFilesDesc')}</small>
                </span>
              </button>
              <button
                type="button"
                role="menuitem"
                data-testid="chat-add-dir"
                disabled={!enabled || sample}
                title={sample ? t('chat.action.unavailable') : t('chat.composer.chooseDirDesc')}
                onClick={() => void addDirFromPicker()}
              >
                <span className="chat-pick-icon is-dir"><Icon name="folder" size={14} /></span>
                <span>
                  <b>{t('chat.composer.chooseDir')}</b>
                  <small>{t('chat.composer.chooseDirDesc')}</small>
                </span>
              </button>
            </div>
            <div className="chat-attachment-group">
              <div className="chat-pick-group-label">{t('chat.composer.skill')}</div>
              <button
                type="button"
                role="menuitem"
                data-testid="chat-add-skill"
                disabled={!enabled || sample}
                title={sample ? t('chat.action.unavailable') : t('chat.composer.skillDesc')}
                onClick={addSkill}
              >
                <span className="chat-pick-icon is-skill"><Icon name="puzzle" size={14} /></span>
                <span>
                  <b>{t('chat.composer.skill')}</b>
                  <small>{t('chat.composer.skillDesc')}</small>
                </span>
              </button>
            </div>
          </div>
        ) : null}
        <div className="chat-composer-bar">
          <button
            ref={composerPlusRef}
            type="button"
            className="chat-composer-plus"
            data-testid="chat-composer-plus"
            aria-label={t('chat.composer.add')}
            aria-expanded={attachmentOpen}
            disabled={!enabled}
            onClick={() => setAttachmentOpen(!attachmentOpen)}
          >
            <Icon name="plus" size={14} />
          </button>
          <ComposerMenu
            testId="chat-model-select"
            menuTestId="chat-model-menu"
            label={t('chat.composer.model')}
            icon="sparkle"
            value={modelValue}
            emptyLabel={t('chat.model.none')}
            groups={modelGroups}
            disabled={!enabled}
            headAction={
              live
                ? {
                    label: t('chat.live.syncModels'),
                    busy: live.syncing,
                    testId: 'chat-models-sync',
                    onClick: () => void live.onSync(),
                  }
                : undefined
            }
            onPick={pickModel}
          />
          <ComposerMenu
            testId="chat-thinking-select"
            menuTestId="chat-thinking-menu"
            label="Thinking effort"
            icon="brain"
            value={thinkingValue}
            groups={thinkingGroups}
            disabled={!enabled}
            width={180}
            onPick={(value) => setThinking(value as ThinkingLevel)}
          />
          {/* A trusted workspace is the one mode that stops asking, so it is
              also the one mode that reads as a warning: red trigger once chosen,
              and the switch only happens after the reader confirms in a dialog.
              Only the "full" option is red — the other three stay neutral. */}
          <ComposerMenu
            testId="chat-permission-select"
            menuTestId="chat-permission-menu"
            label={t('chat.composer.permission')}
            tip={t('chat.composer.permission.hint')}
            icon={permission === 'full' ? 'alert' : 'shield'}
            value={permission}
            groups={permissionGroups}
            disabled={!enabled}
            danger={permission === 'full'}
            width={220}
            onPick={(next) => {
              if (next === 'full' && permission !== 'full') {
                onTrust()
                return
              }
              setPermission(next as PermissionMode)
            }}
          />
          <ContextAsideSlot />
          <div className="chat-composer-actions">
            <button
              type={stopMode ? 'button' : 'submit'}
              className="chat-send"
              data-testid="chat-send"
              data-mode={stopMode ? 'stop' : 'send'}
              aria-label={t(stopMode ? 'chat.composer.stop' : 'chat.composer.send')}
              title={
                stopMode
                  ? t('chat.composer.stop')
                  : liveBusy
                    ? t(
                        sendShortcut === 'enter'
                          ? 'chat.composer.queueTip.enter'
                          : 'chat.composer.queueTip.ctrlEnter',
                      )
                    : t(
                        sendShortcut === 'enter'
                          ? 'chat.composer.sendTip.enter'
                          : 'chat.composer.sendTip.ctrlEnter',
                      )
              }
              disabled={stopMode ? !live?.running : !enabled || !hasDraft}
              onClick={stopMode ? () => live?.onStop() : undefined}
            >
              <Icon name={stopMode ? 'pause' : 'send'} size={14} />
            </button>
          </div>
        </div>
      </form>
      <span className="sr-only">{language}</span>
    </div>
  )
}

const Composer = memo(ComposerImpl)

/** The context chips a user turn carried, straight from the message meta. */
export function ContextChips({ meta }: { meta?: Record<string, unknown> }) {
  const { t } = useI18n()
  const imageHover = useImageHoverPreview()
  const refs = Array.isArray(meta?.context)
    ? (meta?.context as { kind: string; path?: string; label?: string; truncated?: boolean; outsideRoot?: boolean }[])
    : []
  if (refs.length === 0) return null
  return (
    <div className="chat-context-chips" data-testid="chat-context-chips">
      {refs.map((ref, index) => (
        <span
          key={`${ref.path ?? index}`}
          className={`chat-context-chip${ref.outsideRoot ? ' is-outside' : ''}`}
          title={ref.path ?? ''}
          onMouseEnter={(event) => {
            if (!ref.path) return
            const name = ref.path.split(/[\\/]/).pop() ?? ref.path
            imageHover.show(
              { id: ref.path, name, kind: ref.kind, path: ref.path },
              event.currentTarget,
            )
          }}
          onMouseLeave={imageHover.hide}
        >
          <Icon name={ref.kind === 'skill' ? 'puzzle' : ref.kind === 'dir' ? 'folder' : 'file'} size={11} />
          <b>{ref.label ?? ref.path?.split(/[\\/]/).pop() ?? ref.kind}</b>
          {ref.label && ref.label !== ref.path?.split(/[\\/]/).pop() ? (
            <small>{ref.path?.split(/[\\/]/).pop()}</small>
          ) : null}
          {ref.truncated ? <small>{t('chat.context.truncated')}</small> : null}
          {ref.outsideRoot ? <small>{t('chat.context.outside')}</small> : null}
        </span>
      ))}
      {imageHover.hover ? (
        <span
          className="chat-image-hover"
          style={{ left: `${imageHover.hover.left}px`, top: `${imageHover.hover.top}px` }}
          data-placement={imageHover.hover.placement}
          data-testid="attachment-image-preview"
          aria-hidden="true"
        >
          <img src={imageHover.hover.src} alt="" />
        </span>
      ) : null}
    </div>
  )
}

/** One provider/run failure card. Live and stored failures share it so the
 * message reads the same before and after a reload. */
function FailureCard({
  testId,
  message,
  onRetry,
}: {
  testId: string
  message: string
  onRetry?: () => void
}) {
  const { t } = useI18n()
  const detail = message.trim() || t('chat.live.failure')
  return (
    <section
      className="chat-state-card chat-tone-danger"
      role="alert"
      aria-label={t('chat.live.failure')}
      data-testid={testId}
    >
      <span className="chat-state-icon">
        <Icon name="alert" size={14} />
      </span>
      <div className="chat-state-copy">
        <b>{t('chat.live.failure')}</b>
        <span>{detail}</span>
      </div>
      {onRetry ? (
        <button type="button" className="chat-btn chat-btn-sm" onClick={onRetry}>
          {t('chat.live.retry')}
        </button>
      ) : null}
    </section>
  )
}

/**
 * The live turn's timeline, rendered with the prototype's thinking / tool /
 * confirmation / state vocabulary. Every stage is derived from an event the
 * runtime actually wrote to the ledger — no invented reasoning text.
 */
function LiveTurnTimeline({
  showTimeline,
  showUsage,
  events,
  parts,
  disclosure,
  pending,
  running,
  startedAt,
  failure,
  agentLabel,
  agentAvatar,
  sources,
  onCite,
  onAnswerUi,
  onApprove,
  onRetry,
  onOpenPath,
  onPathError,
}: {
  showTimeline: boolean
  showUsage: boolean
  events: SessionEvent[]
  parts: TurnPart[]
  /** The live turn's disclosure state, owned by the page so it is scoped. */
  disclosure?: DisclosureApi
  pending: ApprovalRequest | null
  running: boolean
  startedAt: number | null
  failure: TurnFailure | null
  /** Who answers this turn: a saved agent's name, or the runtime ("pi"). */
  agentLabel: string
  agentAvatar: string
  sources: number
  onCite: () => void
  onAnswerUi?: (request: UiRequest, answer: UiAnswer) => void
  onApprove: (decision: ApprovalDecision) => void
  onRetry: () => void
  onOpenPath?: (path: string) => void
  onPathError?: (message: string) => void
}) {
  const { t } = useI18n()
  const [elapsed, setElapsed] = useState(0)

  useEffect(() => {
    if (!running || !startedAt) {
      setElapsed(0)
      return
    }
    const tick = () => setElapsed(Math.max(0, Math.floor((Date.now() - startedAt) / 1000)))
    tick()
    const timer = window.setInterval(tick, 1000)
    return () => window.clearInterval(timer)
  }, [running, startedAt])

  const stages: string[] = []
  const seen = new Set<string>()
  const add = (key: string, label: string) => {
    if (seen.has(key)) return
    seen.add(key)
    stages.push(label)
  }
  for (const event of events) {
    switch (event.kind) {
      // `session_started` / `turn_started` carry no information the reader does
      // not already have ("you pressed send"), so the timeline starts at the
      // first thing that actually happened.
      case 'context_attached': {
        const refs = event.payload.refs
        add('context', t('chat.live.stageContext', { count: Array.isArray(refs) ? refs.length : 0 }))
        break
      }
      case 'tool_call':
        add(`tool-${event.seq}`, t('chat.live.stageTool', { name: String(event.payload.tool ?? 'tool') }))
        break
      // One stage per delegated agent, so the timeline says "delegated to X"
      // instead of hiding a whole sub-agent behind the parent's tool calls.
      case 'sub_agent': {
        if (event.payload.phase !== 'started') break
        const id = String(event.payload.agentId ?? '')
        const name = String(event.payload.name ?? id)
        add(`agent-${id}`, t('chat.live.stageAgent', { name }))
        break
      }
      case 'approval_request':
        add('approval', t('chat.live.stageApproval'))
        break
      // Streaming text and a clean finish are the conversation itself, not
      // execution steps. Putting them here produced a "1 开始输出回复" card
      // after every single answer.
      case 'aborted':
        add('stopped', t('chat.live.stageStopped'))
        break
      case 'error':
        add('error', t('chat.live.stageError'))
        break
      default:
        break
    }
  }

  const retrying = running ? activeAutoRetry(events) : null
  const retryTitle = retrying
    ? retrying.attempt !== null && retrying.maxAttempts !== null
      ? t('chat.live.retrying', { attempt: retrying.attempt, max: retrying.maxAttempts })
      : t('chat.live.retryingPlain')
    : ''

  // Summed, not "the last usage event": a turn with tool calls is several model
  // requests, and each one is billed. The previous code read `inputTokens` and
  // fell back to `totalTokens` (so input looked plausible) while no runtime
  // sends `outputTokens` at all, which is why output always read zero.
  const usage = turnUsage(events)

  return (
    <>
      {/* Everything the runtime produced, in the order it produced it, then
          the answer. The same stack is what the settled message shows, so a
          turn does not re-arrange itself when the reply lands. */}
      {running ? (
        <article className="chat-msg" data-testid="chat-message-streaming">
          <div className="chat-agent-head">
            <span className="chat-agent-badge" data-testid="chat-speaker-badge">
              <AgentAvatar avatar={agentAvatar} name={agentLabel} testId="chat-speaker-avatar" />
            </span>
            <span className="chat-agent-name" data-testid="chat-speaker-name">
              {agentLabel}
            </span>
            {/* No "generating" badge next to the name: the typing dots under
                the last block already say the turn is live. */}
          </div>
          {parts.length > 0 ? (
            <TurnPartsList
              parts={parts}
              live
              disclosure={disclosure}
              sources={sources}
              onCite={onCite}
              onAnswerUi={onAnswerUi}
              onOpenPath={onOpenPath}
              onPathError={onPathError}
            />
          ) : null}
          {/* Nothing written yet, or the runtime is between steps: keep the
              three dots under the last block so the turn still reads as live. */}
          {parts.length === 0 || parts[parts.length - 1].kind !== 'text' ? (
            <div className="chat-stream-status" role="status" aria-label={t('chat.live.generating')}>
              <span className="chat-typing" aria-hidden="true">
                <i />
                <i />
                <i />
              </span>
            </div>
          ) : null}
          {retrying ? (
            <section
              className="chat-state-card chat-tone-warn"
              role="status"
              aria-label={retryTitle}
              data-testid="chat-live-retry"
            >
              <span className="chat-state-icon">
                <Icon name="alert" size={14} />
              </span>
              <div className="chat-state-copy">
                <b>{retryTitle}</b>
                {retrying.message ? <span>{retrying.message}</span> : null}
              </div>
            </section>
          ) : null}
          <div className="chat-msg-meta">
            <span>
              {elapsed < 60
                ? t('chat.live.elapsed', { seconds: elapsed })
                : t('chat.live.elapsedClock', { clock: formatElapsed(elapsed) })}
            </span>
            {showUsage && usage ? (
              <span>
                {' · '}
                <UsageLine usage={usage} />
              </span>
            ) : null}
          </div>
        </article>
      ) : null}
      {showTimeline && stages.length > 0 ? (
        <ThinkingBlock title={t('chat.live.timeline')} steps={stages} initialOpen={running} />
      ) : null}
      {/* A run that already ended must not keep its card: the host has dropped
          the question, so pressing "allow" would look like a dead button. */}
      {pending && running ? <ApprovalCard request={pending} onDecision={onApprove} /> : null}
      {failure ? (
        <FailureCard testId="chat-live-failure" message={failure.message} onRetry={onRetry} />
      ) : null}
    </>
  )
}

/** The call itself: what a card and a step are both about. */
type ToolRecord = {
  id?: string
  name: string
  args: string
  ok: boolean | null
  output: string
  images?: PiImage[]
  durationMs?: number | null
}

/** The pictures a tool returned: the answer itself, so they never hide. */
function ToolImages({ tool }: { tool: ToolRecord }) {
  const { t } = useI18n()
  if (!tool.images || tool.images.length === 0) return null
  return (
    <div className="chat-tool-images" data-testid="chat-tool-images">
      {tool.images.map((image, index) => (
        <figure key={`${tool.id}-image-${index}`}>
          <img src={imageSrc(image)} alt={t('chat.tool.imageAlt')} />
          <figcaption>{t('chat.tool.imageCaption', { tool: tool.name })}</figcaption>
        </figure>
      ))}
    </div>
  )
}

/**
 * What the call printed, with the one control that hands it over.
 *
 * `tool.output || tool.args` is the body: a call that printed nothing still
 * shows what it was asked to do. Folding a row changes neither the text nor
 * what the copy button puts on the clipboard.
 */
function ToolOutput({ tool }: { tool: ToolRecord }) {
  const { t } = useI18n()
  const [copied, setCopied] = useState(false)
  const timer = useRef<number | null>(null)
  useEffect(
    () => () => {
      if (timer.current !== null) window.clearTimeout(timer.current)
    },
    [],
  )
  const body = tool.output || tool.args
  return (
    <div className="chat-tool-detail" data-testid="chat-tool-detail">
      <div className="chat-tool-detail-head">
        <span>{t('chat.tool.output')}</span>
        <button
          type="button"
          className="chat-copy-btn"
          data-testid="chat-tool-copy"
          aria-label={copied ? t('chat.markdown.copied') : t('chat.tool.copy')}
          title={copied ? t('chat.markdown.copied') : t('chat.tool.copy')}
          onClick={() => {
            void copyText(body).then((ok) => {
              if (!ok) return
              setCopied(true)
              if (timer.current !== null) window.clearTimeout(timer.current)
              timer.current = window.setTimeout(() => setCopied(false), 1600)
            })
          }}
        >
          <Icon name={copied ? 'check' : 'copy'} size={12} />
        </button>
      </div>
      <pre className="chat-tool-body">{body}</pre>
    </div>
  )
}

/**
 * The second layer of a step: the call's own content.
 *
 * The step owns the row and the folding; this owns only what the call produced,
 * so the transcript keeps exactly one implementation of the output text, its
 * escaping and its copy control.
 */
function ToolDetail({ tool }: { tool: ToolRecord }) {
  return (
    <>
      <ToolImages tool={tool} />
      <ToolOutput tool={tool} />
    </>
  )
}

/**
 * One tool call that stands on its own: failed, unresolved or holding pictures.
 *
 * `target` is the caller's one-line title for the call. It is handed in rather
 * than derived here because the same card draws the untouched path of a turn
 * the ledger cannot vouch for, and that path prints the arguments it has always
 * printed: only a folded turn narrows the line. The whole arguments stay one
 * click away in the detail.
 */
function LiveToolCard({
  tool,
  settled = false,
  target,
}: {
  tool: ToolRecord
  /** The turn is over: a call with no result will never get one. */
  settled?: boolean
  /** A short title for the row; without it the raw arguments are the title. */
  target?: string
}) {
  const { t } = useI18n()
  const [open, setOpen] = useState(false)
  // Three states, not two: a call with no result is *waiting* while its turn
  // runs and *unknown* once the turn is over. Both used to read as "running",
  // so a crashed run left a spinner on a call that had already ended.
  const status = toolStatus(tool, settled ? 'completed' : 'live')
  const statusIcon = TOOL_STATUS_ICON[status]
  const duration = formatToolDuration(tool.durationMs)
  // What the row says about the call: the target when the caller has one, the
  // arguments otherwise. The hover title is the same text, never the full JSON
  // the detail holds.
  const title = target ?? tool.args
  // The same shape the step rows use, so a card and the row that would hold it
  // inside a folded turn agree about what ran: `bash` is shell work, whatever
  // its name happens to be.
  const icon = STEP_ICON[toolCategory(tool.name)]
  return (
    <section
      className={`chat-tool is-live${open ? ' is-open' : ''}`}
      data-testid="chat-live-tool"
      data-status={status}
      aria-expanded={open}
    >
      <button type="button" className="chat-tool-row" aria-label={t('chat.tool.toggle')} onClick={() => setOpen(!open)}>
        <span className="chat-tool-icon" data-icon={icon}>
          <Icon name={icon} size={12} />
        </span>
        <span className="chat-tool-name">{tool.name}</span>
        <span className="chat-tool-arg" title={title}>
          {title}
        </span>
        <span className={`chat-tool-status is-${status}`} data-testid="chat-tool-status">
          {duration ? <span className="chat-tool-status-duration">{duration}</span> : null}
          <span className="chat-tool-status-icon" data-icon={statusIcon}>
            <Icon name={statusIcon} size={10} />
          </span>
        </span>
        <span className="chat-tool-caret" aria-hidden="true">
          <Icon name="chevDown" size={10} />
        </span>
      </button>
      {/* Pictures are the tool's answer, not debug detail: show them in place
          even while the text output is folded away. */}
      <ToolImages tool={tool} />
      {open ? <ToolOutput tool={tool} /> : null}
    </section>
  )
}

/**
 * The card a blocked run is waiting on.
 *
 * Closing it is a real answer (`cancel`): leaving a question answerable after
 * the user walked away would let a later click approve a path they never saw.
 */
function ApprovalCard({
  request,
  onDecision,
}: {
  request: { id: string; title: string; detail: string; kind: string }
  onDecision: (decision: 'allow' | 'deny' | 'cancel') => void
}) {
  const { t } = useI18n()
  return (
    <section className="chat-confirm" data-testid="chat-approval" role="alert" aria-label={request.title}>
      <div className="chat-confirm-head">
        <Icon name="shield" size={14} />
        <span>{request.title}</span>
        <span className="chat-badge chat-tone-warn">{request.kind}</span>
      </div>
      <div className="chat-confirm-body">
        <p>
          {t(
            request.kind === 'read_outside_project'
              ? 'chat.confirm.outside'
              : 'chat.confirm.desc',
          )}
        </p>
        <pre className="chat-confirm-code">{request.detail}</pre>
      </div>
      <div className="chat-confirm-foot">
        <span>{t('chat.confirm.hint')}</span>
        <button type="button" className="chat-btn chat-btn-sm" onClick={() => onDecision('deny')}>
          {t('chat.confirm.deny')}
        </button>
        <button type="button" className="chat-btn chat-btn-sm" onClick={() => onDecision('cancel')}>
          {t('chat.confirm.cancel')}
        </button>
        <button type="button" className="chat-btn chat-btn-sm chat-btn-primary" onClick={() => onDecision('allow')}>
          {t('chat.confirm.once')}
        </button>
      </div>
    </section>
  )
}

