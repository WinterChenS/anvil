// The independent Anvi timeline, laid out as a chat-first page.
//
// One page, one persistent conversation: one centred scrollable stream whose
// bubbles and inline work cards carry the whole story, and a composer anchored
// to the bottom. Run settings live in the app Settings page; this page only
// reads snapshots, sends explicit commands, shows read/command failures and
// hands browser control back when the page is hidden, blurred or unmounted. It
// never polls while disabled and never collects keystroke contents.

import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ClipboardEvent as ReactClipboardEvent,
  type CSSProperties,
  type DragEvent as ReactDragEvent,
  type FormEvent,
  type KeyboardEvent as ReactKeyboardEvent,
  type MouseEvent as ReactMouseEvent,
} from 'react'
import { useI18n } from '../../i18n/LanguageProvider'
import type { Language, MessageKey } from '../../i18n/catalogue'
import Icon from '../../shell/Icon'
import {
  BROWSER_SHOW_EVENT,
  BROWSER_TABS_EVENT,
  invokeHost,
  isTauriHost,
  listenHost,
  type BrowserShowPayload,
} from '../../host/tauri'
import {
  browserAction,
  browserBounds,
  browserClose,
  browserOpen,
  browserOpenFile,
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
import { useAutoGrow } from '../chat/useAutoGrow'
import { PREF_SUPERBOT_TASK_DEBUG, useBoolPreference, useSendShortcut } from '../../preferences/flags'
import { SUPERBOT_ROUTE } from '../../shell/routes'
import {
  describeSuperbotError,
  loadSuperbotSnapshot,
  sendSuperbotCommand,
  subscribeSuperbotChanged,
  subscribeSuperbotStream,
  type SuperbotCommand,
  type SuperbotCredentialAttachment,
  type SuperbotCredentialResult,
  type SuperbotFileAttachment,
  type SuperbotMessage,
  type SuperbotScheduleAttachment,
  type SuperbotSnapshot,
  type SuperbotTask,
} from './client'
import {
  ensureWorkspace,
  pickWorkspace,
  pickWorkspaceFiles,
  readImagePreview,
} from '../../workspace/client'
import {
  insertAttachmentTokens,
  isImageAttachment,
  nextAttachmentAlias,
  removeAttachmentToken,
} from '../chat/attachmentTokens'
import {
  PASTED_IMAGE_TYPES,
  pasteSignature,
  pastedImageFiles,
  savePastedImages,
} from '../chat/paste'
import {
  BUSY_OPERATION_EMOJI,
  busyOperation,
  busyOperationEmoji,
  isLiveTask,
} from './busyOperation'
import { reduceStreamingReply, type StreamingReply } from './streaming'
import { useLiveBusyOperation } from './liveBusyOperation'
import CredentialCard from './CredentialCard'
import CredentialModal from './CredentialModal'
import ScheduleAttachmentCard from './ScheduleAttachmentCard'
import {
  useScheduleInlineController,
  type ScheduleInlineController,
} from './scheduleInline'
import SuperbotSidebar, { type SidebarCommand, type SidebarTab } from './SuperbotSidebar'
import { anviSubagentActive } from './AnviPanels'
import { CollabEventCard } from './CollabEventCard'
import { useAnviUi } from './useAnviUi'
import { useStreamFollowScroll } from './useStreamFollowScroll'
import {
  MessageMenu,
  readSuperbotReactions,
  writeSuperbotReactions,
  type MessageMenuRole,
  type MessageMenuTarget,
  type ReactionMap,
} from './MessageMenu'
import {
  buildSuperbotTimeline,
  selectTimelineCollabEvents,
  SYNTHETIC_APPROVAL_ATTACH,
  type ApprovalDecision,
  type BubbleChoiceEntry,
  type LocalChoice,
  type LocalPendingChoice,
  type PendingBubbleEntry,
  type TimelineEntry,
} from './timeline'
import './superbot.css'

/** Minimum interval between `{type:'activity'}` timestamps while proactive is on. */
export const ACTIVITY_THROTTLE_MS = 30_000

/**
 * How long the previous processing pill spends leaving before the replacement
 * keyed by the newest follow-up user message enters. Slightly longer than the
 * exit CSS animation so the old pill is fully gone before the swap.
 */
export const THINKING_REPLACE_EXIT_MS = 160

type ReadFailure = { kind: 'host' } | { kind: 'error'; message: string }

type ThinkingPhase = 'entering' | 'leaving'

interface ThinkingFrame {
  /** Newest user message id the processing pill belongs to. */
  key: string
  phase: ThinkingPhase
}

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

/** Prompt starters only fill the composer; they never send on their own. */
const STARTER_KEYS: MessageKey[] = [
  'superbot.starter.models',
  'superbot.starter.bots',
  'superbot.starter.tasks',
]

function isLiveBrowserTask(task: SuperbotTask): boolean {
  return task.kind === 'browser' && isLiveTask(task)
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

/** Backend `MAX_INPUT_ATTACHMENTS`; the composer refuses more picks/drops. */
const MAX_COMPOSER_ATTACHMENTS = 8

interface ComposerAttachment {
  id: string
  kind: 'file' | 'dir'
  name: string
  path: string
  /** Display token inserted into the draft, e.g. `[图片1]`; sent as `label`. */
  label: string
  size?: number
  image: boolean
}

function attachmentNameFromPath(path: string): string {
  return path.replace(/[\\/]+$/, '').split(/[\\/]/).pop() || path
}

function dragHasFiles(event: ReactDragEvent<HTMLElement>): boolean {
  const types = event.dataTransfer?.types
  return Boolean(types && Array.from(types).includes('Files'))
}

function nativeDragPaths(payload: unknown): string[] {
  if (Array.isArray(payload)) {
    return payload.filter(
      (path): path is string => typeof path === 'string' && path.trim().length > 0,
    )
  }
  if (!payload || typeof payload !== 'object') return []
  const paths = (payload as { paths?: unknown }).paths
  if (!Array.isArray(paths)) return []
  return paths.filter((path): path is string => typeof path === 'string' && path.trim().length > 0)
}

function formatAttachmentBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 B'
  if (bytes < 1024) return `${Math.round(bytes)} B`
  const units = ['KB', 'MB', 'GB', 'TB']
  let value = bytes / 1024
  let index = 0
  while (value >= 1024 && index < units.length - 1) {
    value /= 1024
    index += 1
  }
  return `${value >= 10 ? Math.round(value) : value.toFixed(1)} ${units[index]}`
}

const SUPERBOT_RAIL_WIDTH_KEY = 'anvil.superbot.railWidth'
/** A remembered pane can be as wide as a large monitor allows. */
const SUPERBOT_MAX_REMEMBERED_RAIL_WIDTH = 4000
/** Narrowest the right pane may be dragged to. */
const MIN_SUPERBOT_RAIL_WIDTH = 300
/** The chat column keeps at least this much room. */
const MIN_SUPERBOT_CHAT_WIDTH = 360
/** ...and at least this share of the window on very wide monitors. */
const MIN_SUPERBOT_CHAT_RATIO = 0.18
/** One arrow-key press on the separator. */
const SUPERBOT_RAIL_KEY_STEP = 24

/** The right pane remembers its width; it is a preference, not session state. */
function readSuperbotRailWidth(): number {
  try {
    const raw = window.localStorage.getItem(SUPERBOT_RAIL_WIDTH_KEY)
    const value = raw ? Number(raw) : Number.NaN
    if (
      Number.isFinite(value) &&
      value >= MIN_SUPERBOT_RAIL_WIDTH &&
      value <= SUPERBOT_MAX_REMEMBERED_RAIL_WIDTH
    ) {
      return value
    }
  } catch {
    /* a browser without storage is fine */
  }
  return 400
}

function writeSuperbotRailWidth(width: number) {
  try {
    window.localStorage.setItem(SUPERBOT_RAIL_WIDTH_KEY, String(Math.round(width)))
  } catch {
    /* the width simply will not be remembered */
  }
}

/**
 * The right pane's left edge, as a draggable and keyboard-operable separator.
 * The page owns the grid width; the pane reports the reader's choice.
 */
function SuperbotRailResizer({
  width,
  onResize,
}: {
  width: number
  onResize: (width: number) => void
}) {
  const { t } = useI18n()
  const drag = useRef<{ pointer: number; startX: number; startWidth: number } | null>(null)
  const [dragging, setDragging] = useState(false)

  const emit = (width: number) => {
    const chatMin = Math.max(
      MIN_SUPERBOT_CHAT_WIDTH,
      Math.round(window.innerWidth * MIN_SUPERBOT_CHAT_RATIO),
    )
    const max = Math.max(MIN_SUPERBOT_RAIL_WIDTH, window.innerWidth - chatMin)
    onResize(Math.min(max, Math.max(MIN_SUPERBOT_RAIL_WIDTH, Math.round(width))))
  }

  return (
    <div
      className={`sb-rail-resizer${dragging ? ' is-dragging' : ''}`}
      aria-valuenow={width}
      role="separator"
      aria-orientation="vertical"
      aria-label={t('superbot.rail.resize')}
      data-testid="superbot-rail-resizer"
      tabIndex={0}
      onPointerDown={(event) => {
        if (event.button !== 0) return
        drag.current = { pointer: event.pointerId, startX: event.clientX, startWidth: width }
        event.currentTarget.setPointerCapture?.(event.pointerId)
        document.body.classList.add('is-resizing-rail')
        setDragging(true)
      }}
      onPointerMove={(event) => {
        const state = drag.current
        if (!state || state.pointer !== event.pointerId) return
        // Dragging left makes the pane wider, so the delta is subtracted.
        emit(state.startWidth + (state.startX - event.clientX))
      }}
      onPointerUp={(event) => {
        if (drag.current?.pointer !== event.pointerId) return
        drag.current = null
        document.body.classList.remove('is-resizing-rail')
        setDragging(false)
        event.currentTarget.releasePointerCapture?.(event.pointerId)
      }}
      onKeyDown={(event) => {
        if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return
        event.preventDefault()
        emit(width + (event.key === 'ArrowLeft' ? SUPERBOT_RAIL_KEY_STEP : -SUPERBOT_RAIL_KEY_STEP))
      }}
    >
      <span aria-hidden="true" />
    </div>
  )
}

type AttachmentSegment =
  | { key: string; type: 'schedule'; index: number; attachment: SuperbotScheduleAttachment }
  | { key: string; type: 'html'; index: number; attachment: SuperbotFileAttachment }
  | { key: string; type: 'images'; index: number; attachments: SuperbotFileAttachment[] }
  | { key: string; type: 'file'; index: number; attachment: SuperbotFileAttachment }
  | { key: string; type: 'credential'; index: number; attachment: SuperbotCredentialAttachment }

type SavedCredentialState = Record<string, { savedAt: number; savedFields: string[] }>

type ReplyTarget = { messageId: string; role: MessageMenuRole; snippet: string }

function replySnippet(text: string): string {
  return text.replace(/\s+/g, ' ').trim().slice(0, 160)
}

function selectedTextInRow(row: HTMLElement | null): string {
  if (!row) return ''
  const selection = window.getSelection()
  if (!selection || selection.rangeCount === 0 || selection.isCollapsed) return ''
  const text = selection.toString().trim()
  if (!text) return ''
  const range = selection.getRangeAt(0)
  const node = range.commonAncestorContainer
  const element = node.nodeType === Node.TEXT_NODE ? node.parentElement : (node as Element | null)
  if (!element || !row.contains(element)) return ''
  return text
}

function groupTaskAttachments(attachments: SuperbotSnapshot['tasks'][number]['attachments']): AttachmentSegment[] {
  const list = attachments ?? []
  const images = list.filter(
    (entry): entry is SuperbotFileAttachment => entry.kind === 'image',
  )
  const segments: AttachmentSegment[] = []
  let galleryAdded = false
  list.forEach((entry, index) => {
    if (entry.kind === 'image') {
      if (galleryAdded) return
      galleryAdded = true
      segments.push({ key: `images-${index}`, type: 'images', index, attachments: images })
      return
    }
    if (entry.kind === 'schedule') {
      segments.push({ key: `schedule-${index}`, type: 'schedule', index, attachment: entry })
      return
    }
    if (entry.kind === 'html') {
      segments.push({ key: `html-${index}`, type: 'html', index, attachment: entry })
      return
    }
    if (entry.kind === 'credential_request') {
      segments.push({ key: `credential-${index}`, type: 'credential', index, attachment: entry })
      return
    }
    segments.push({ key: `file-${index}`, type: 'file', index, attachment: entry })
  })
  return segments
}

function AttachmentImageThumb({
  taskId,
  attachment,
  index,
  loadImage,
  onOpenImage,
  t,
}: {
  taskId: string
  attachment: SuperbotFileAttachment
  index: number
  loadImage: (path: string) => Promise<string>
  onOpenImage: (attachment: SuperbotFileAttachment) => void
  t: Translate
}) {
  const [src, setSrc] = useState<string | null>(null)
  const [failed, setFailed] = useState(false)
  useEffect(() => {
    let active = true
    setSrc(null)
    setFailed(false)
    void loadImage(attachment.path)
      .then((value) => {
        if (!active) return
        setSrc(value)
      })
      .catch(() => {
        if (active) setFailed(true)
      })
    return () => {
      active = false
    }
  }, [attachment.path, loadImage])
  return (
    <button
      type="button"
      className={`sb-attach-thumb${failed ? ' is-missing' : ''}`}
      data-testid={`superbot-attachment-thumb-${taskId}-${index}`}
      data-loaded={src ? 'true' : 'false'}
      aria-label={t('superbot.attachment.image.open', { name: attachment.name })}
      title={attachment.relative ?? attachment.name}
      onClick={() => onOpenImage(attachment)}
    >
      {src ? (
        <img src={src} alt={attachment.name} />
      ) : (
        <span className="sb-attach-thumb-fallback" aria-hidden="true">
          <Icon name="file" size={18} />
          <span>{failed ? t('superbot.attachment.image.error') : attachment.typeLabel}</span>
        </span>
      )}
      <span className="sb-attach-thumb-name">{attachment.name}</span>
    </button>
  )
}

function TaskAttachments({
  taskId,
  attachments,
  language,
  loadImage,
  credentialSaved,
  onOpenHtml,
  onOpenImage,
  onOpenFile,
  onRevealFile,
  onDownloadFile,
  onOpenCredential,
  scheduleInline,
  t,
}: {
  taskId: string
  attachments: SuperbotSnapshot['tasks'][number]['attachments']
  language: Language
  loadImage: (path: string) => Promise<string>
  credentialSaved: SavedCredentialState
  onOpenHtml: (attachment: SuperbotFileAttachment) => void
  onOpenImage: (attachment: SuperbotFileAttachment) => void
  onOpenFile: (attachment: SuperbotFileAttachment) => void
  onRevealFile: (attachment: SuperbotFileAttachment) => void
  onDownloadFile: (attachment: SuperbotFileAttachment) => void
  onOpenCredential: (attachment: SuperbotCredentialAttachment) => void
  scheduleInline: ScheduleInlineController
  t: Translate
}) {
  const segments = groupTaskAttachments(attachments)
  if (segments.length === 0) return null
  return (
    <div className="sb-attachments" data-testid={`superbot-task-attachments-${taskId}`}>
      {segments.map((segment) => {
        if (segment.type === 'schedule') {
          return (
            <ScheduleAttachmentCard
              key={segment.key}
              attachment={segment.attachment}
              controller={scheduleInline}
              language={language}
              t={t}
            />
          )
        }
        if (segment.type === 'html') {
          const attachment = segment.attachment
          return (
            <article
              key={segment.key}
              className="sb-attach sb-attach-html"
              data-kind="html"
              data-testid={`superbot-attachment-html-${taskId}-${segment.index}`}
            >
              <button
                type="button"
                className="sb-attach-html-open"
                data-testid={`superbot-attachment-html-open-${taskId}-${segment.index}`}
                aria-label={t('superbot.attachment.html.open', { name: attachment.name })}
                onClick={() => onOpenHtml(attachment)}
              >
                <span className="sb-attach-cover" aria-hidden="true">
                  <span className="sb-attach-cover-badge">HTML</span>
                  <span className="sb-attach-cover-doc">
                    <Icon name="file" size={24} />
                  </span>
                </span>
                <span className="sb-attach-html-body">
                  <span className="sb-attach-html-title" title={attachment.relative ?? attachment.path}>
                    {attachment.name}
                  </span>
                  <span className="sb-attach-html-sub">
                    {attachment.relative ?? t('superbot.attachment.html.hint')}
                  </span>
                  <span className="sb-attach-html-meta">
                    <span className="sb-attach-tag">{attachment.typeLabel}</span>
                    <span>{t('superbot.attachment.html.hint')}</span>
                    {attachment.bytes !== undefined ? (
                      <span>{formatAttachmentBytes(attachment.bytes)}</span>
                    ) : null}
                  </span>
                </span>
              </button>
              <div className="sb-attach-html-actions">
                <button
                  type="button"
                  className="sb-btn sb-btn-sm sb-btn-ghost"
                  data-testid={`superbot-attachment-download-${taskId}-${segment.index}`}
                  aria-label={t('superbot.attachment.download', { name: attachment.name })}
                  disabled={!attachment.path.trim()}
                  onClick={() => onDownloadFile(attachment)}
                >
                  <Icon name="download" size={12} />
                  <span>{t('superbot.attachment.downloadAction')}</span>
                </button>
              </div>
            </article>
          )
        }
        if (segment.type === 'images') {
          return (
            <article
              key={segment.key}
              className="sb-attach sb-attach-gallery"
              data-kind="images"
              data-testid={`superbot-attachment-images-${taskId}-${segment.index}`}
            >
              <div className="sb-attach-gallery-row">
                {segment.attachments.map((attachment, offset) => {
                  const originalIndex = segment.index + offset
                  return (
                    <div
                      key={`${attachment.path}-${originalIndex}`}
                      className="sb-attach-thumb-wrap"
                    >
                      <AttachmentImageThumb
                        taskId={taskId}
                        attachment={attachment}
                        index={originalIndex}
                        loadImage={loadImage}
                        onOpenImage={onOpenImage}
                        t={t}
                      />
                      <button
                        type="button"
                        className="sb-attach-thumb-download"
                        data-testid={`superbot-attachment-download-${taskId}-${originalIndex}`}
                        aria-label={t('superbot.attachment.download', { name: attachment.name })}
                        title={t('superbot.attachment.downloadAction')}
                        disabled={!attachment.path.trim()}
                        onClick={() => onDownloadFile(attachment)}
                      >
                        <Icon name="download" size={12} />
                      </button>
                    </div>
                  )
                })}
              </div>
              <p className="sb-attach-gallery-hint">
                {t('superbot.attachment.image.hint', { count: segment.attachments.length })}
              </p>
            </article>
          )
        }
        if (segment.type === 'credential') {
          const attachment = segment.attachment
          const resolved =
            attachment.resolvedAt !== null || Boolean(credentialSaved[attachment.requestId])
          return (
            <CredentialCard
              key={segment.key}
              taskId={taskId}
              index={segment.index}
              attachment={attachment}
              resolved={resolved}
              onOpen={onOpenCredential}
              t={t}
            />
          )
        }
        const attachment = segment.attachment
        const missing = !attachment.path.trim()
        return (
          <article
            key={segment.key}
            className={`sb-attach sb-attach-file${missing ? ' is-missing' : ''}`}
            data-kind="file"
            data-testid={`superbot-attachment-file-${taskId}-${segment.index}`}
          >
            <span className="sb-attach-file-icon" aria-hidden="true">
              <Icon name="file" size={18} />
            </span>
            <div className="sb-attach-file-copy">
              <h4 title={attachment.relative ?? attachment.path}>{attachment.name}</h4>
              <p className="sb-attach-file-meta">
                <span className="sb-attach-tag">{attachment.typeLabel}</span>
                {attachment.bytes !== undefined ? (
                  <span data-testid={`superbot-attachment-size-${taskId}-${segment.index}`}>
                    {formatAttachmentBytes(attachment.bytes)}
                  </span>
                ) : null}
                {attachment.relative ? <span>{attachment.relative}</span> : null}
              </p>
              {missing ? (
                <p className="sb-attach-file-missing" role="status">
                  {t('superbot.attachment.file.missing')}
                </p>
              ) : null}
            </div>
            <div className="sb-attach-file-actions">
              <button
                type="button"
                className="sb-btn sb-btn-sm"
                data-testid={`superbot-attachment-file-open-${taskId}-${segment.index}`}
                disabled={missing}
                onClick={() => onOpenFile(attachment)}
              >
                {t('superbot.attachment.file.open')}
              </button>
              <button
                type="button"
                className="sb-btn sb-btn-sm sb-btn-ghost"
                data-testid={`superbot-attachment-file-reveal-${taskId}-${segment.index}`}
                disabled={missing}
                onClick={() => onRevealFile(attachment)}
              >
                {t('superbot.attachment.file.reveal')}
              </button>
              <button
                type="button"
                className="sb-btn sb-btn-sm sb-btn-ghost"
                data-testid={`superbot-attachment-download-${taskId}-${segment.index}`}
                disabled={missing}
                onClick={() => onDownloadFile(attachment)}
              >
                <Icon name="download" size={12} />
                <span>{t('superbot.attachment.downloadAction')}</span>
              </button>
            </div>
          </article>
        )
      })}
    </div>
  )
}

function TaskCard({
  task,
  pending,
  onCommand,
  t,
  language,
  loadImage,
  credentialSaved,
  onOpenHtml,
  onOpenImage,
  onOpenFile,
  onRevealFile,
  onDownloadFile,
  onOpenCredential,
  scheduleInline,
  debug,
}: {
  task: SuperbotTask
  pending: Record<string, boolean>
  onCommand: RunCommand
  t: (key: MessageKey, params?: Record<string, string | number>) => string
  language: Language
  loadImage: (path: string) => Promise<string>
  credentialSaved: SavedCredentialState
  onOpenHtml: (attachment: SuperbotFileAttachment) => void
  onOpenImage: (attachment: SuperbotFileAttachment) => void
  onOpenFile: (attachment: SuperbotFileAttachment) => void
  onRevealFile: (attachment: SuperbotFileAttachment) => void
  onDownloadFile: (attachment: SuperbotFileAttachment) => void
  onOpenCredential: (attachment: SuperbotCredentialAttachment) => void
  scheduleInline: ScheduleInlineController
  debug: boolean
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
  // Debug off: task cards are host debug detail. Only rich user-facing
  // attachment cards (credential, schedule, file, image, HTML) render; a
  // generic task with no attachments renders nothing at all.
  const attachments = (
    <TaskAttachments
      taskId={task.id}
      attachments={task.attachments}
      language={language}
      loadImage={loadImage}
      credentialSaved={credentialSaved}
      onOpenHtml={onOpenHtml}
      onOpenImage={onOpenImage}
      onOpenFile={onOpenFile}
      onRevealFile={onRevealFile}
      onDownloadFile={onDownloadFile}
      onOpenCredential={onOpenCredential}
      scheduleInline={scheduleInline}
      t={t}
    />
  )
  if (!debug) return attachments
  const canSteer = live && (liveBrowser || (task.kind === 'action' && Boolean(task.sessionId)))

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
      data-kind={task.kind}
      data-debug="true"
    >
      <header className="sb-task-head">
        <span className="sb-task-kind" aria-hidden="true">
          <Icon name={task.kind === 'browser' ? 'globe' : 'zap'} size={14} />
        </span>
        <h3>{task.title}</h3>
        <span className="sb-task-badges">
          <span className="sb-badge">{t(TASK_KIND_KEYS[task.kind])}</span>
          <span className={`sb-badge sb-status-${task.status}`} data-testid={`superbot-task-status-${task.id}`}>
            {statusLabel}
          </span>
        </span>
      </header>
      {task.detail ? <p className="sb-task-detail selectable">{task.detail}</p> : null}
      {attachments}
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
          {canSteer ? (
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

type Translate = (key: MessageKey, params?: Record<string, string | number>) => string

function ApprovalDecisionCard({
  approval,
  now,
  pending,
  selected,
  resolved,
  expired: forcedExpired = false,
  onDecide,
  t,
  language,
}: {
  approval: SuperbotSnapshot['approvals'][number]
  now: number
  pending: Record<string, boolean>
  selected: ApprovalDecision | null
  resolved: boolean
  expired?: boolean
  onDecide: (approval: SuperbotSnapshot['approvals'][number], decision: ApprovalDecision) => void
  t: Translate
  language: Language
}) {
  const expired = selected === null && (forcedExpired || now >= approval.expiresAt)
  const decideKey = `decide:${approval.id}`
  const locked = selected !== null || Boolean(pending[decideKey])
  const approveSelected = selected === 'approve'
  const rejectSelected = selected === 'reject'
  return (
    <article
      className={`sb-approval${expired ? ' is-expired' : ''}${selected !== null ? ' is-resolved' : ''}`}
      data-testid={`superbot-approval-${approval.id}`}
      data-expired={expired ? 'true' : 'false'}
      data-selected={selected ?? 'none'}
      data-resolved={resolved ? 'true' : 'false'}
    >
      <header className="sb-approval-head">
        <span className="sb-approval-icon" aria-hidden="true">
          <Icon name="shield" size={13} />
        </span>
        <h3>{approval.title}</h3>
      </header>
      <p className="sb-approval-preview selectable">{approval.preview}</p>
      {selected === null ? (
        <p className="sb-approval-meta">
          <time dateTime={new Date(approval.expiresAt).toISOString()}>
            {t('superbot.approval.expires', {
              time: formatClock(approval.expiresAt, language),
            })}
          </time>
          <span className="sb-approval-sep" aria-hidden="true">
            ·
          </span>
          <span
            className="sb-approval-remaining"
            role="timer"
            data-testid={`superbot-approval-remaining-${approval.id}`}
          >
            {expired
              ? t('superbot.approval.expired')
              : t('superbot.approval.remaining', {
                  remaining: formatRemaining(approval.expiresAt - now),
                })}
          </span>
        </p>
      ) : null}
      <div className="sb-approval-actions">
        <button
          type="button"
          className={`sb-approval-choice is-primary${approveSelected ? ' is-selected' : ''}${selected === 'reject' ? ' is-dimmed' : ''}`}
          data-testid={`superbot-approve-${approval.id}`}
          aria-pressed={approveSelected}
          disabled={expired || locked}
          onClick={() => onDecide(approval, 'approve')}
        >
          <span>{t('superbot.approval.approve')}</span>
          {approveSelected ? (
            <span className="sb-approval-check" aria-hidden="true">
              <Icon name="check" size={13} />
            </span>
          ) : null}
        </button>
        <button
          type="button"
          className={`sb-approval-choice${rejectSelected ? ' is-selected' : ''}${selected === 'approve' ? ' is-dimmed' : ''}`}
          data-testid={`superbot-reject-${approval.id}`}
          aria-pressed={rejectSelected}
          disabled={expired || locked}
          onClick={() => onDecide(approval, 'reject')}
        >
          <span>{t('superbot.approval.reject')}</span>
          {rejectSelected ? (
            <span className="sb-approval-check" aria-hidden="true">
              <Icon name="check" size={13} />
            </span>
          ) : null}
        </button>
      </div>
    </article>
  )
}

function PendingChoiceCard({
  pending,
  selectedIndex,
  resolved,
  expired,
  commandPending,
  onChoose,
  t,
}: {
  pending: SuperbotSnapshot['pending'][number]
  selectedIndex: number | null
  resolved: boolean
  expired: boolean
  commandPending: boolean
  onChoose: (pending: SuperbotSnapshot['pending'][number], optionIndex: number) => void
  t: Translate
}) {
  return (
    <article
      className={`sb-pending${expired ? ' is-expired' : ''}${resolved ? ' is-resolved' : ''}`}
      data-testid={`superbot-pending-${pending.id}`}
      data-expired={expired ? 'true' : 'false'}
      data-resolved={resolved ? 'true' : 'false'}
      data-selected-index={selectedIndex === null ? 'none' : String(selectedIndex)}
      data-anchor={pending.anchorMessageId ?? 'synthetic'}
    >
      <header className="sb-pending-head">
        <span className="sb-pending-icon" aria-hidden="true">
          <Icon name="help" size={13} />
        </span>
        <h3>{pending.title}</h3>
      </header>
      {pending.background ? (
        <p className="sb-pending-background selectable">{pending.background}</p>
      ) : null}
      <div className="sb-pending-options" role="group" aria-label={pending.title}>
        {pending.options.map((option, index) => {
          const selected = selectedIndex === index
          const dimmed = selectedIndex !== null && !selected
          return (
            <button
              key={`${pending.id}-option-${index}`}
              type="button"
              className={`sb-pending-choice is-primary${selected ? ' is-selected' : ''}${dimmed ? ' is-dimmed' : ''}`}
              data-testid={`superbot-pending-option-${pending.id}-${index}`}
              aria-pressed={selected}
              disabled={expired || selectedIndex !== null || commandPending}
              onClick={() => onChoose(pending, index)}
            >
              <span>{option}</span>
              {selected ? (
                <span className="sb-pending-check" aria-hidden="true">
                  <Icon name="check" size={13} />
                </span>
              ) : null}
            </button>
          )
        })}
      </div>
      {pending.next ? (
        <p className="sb-pending-next" data-testid={`superbot-pending-next-${pending.id}`}>
          {t('superbot.pending.next', { next: pending.next })}
        </p>
      ) : null}
      {expired ? (
        <p className="sb-pending-expired" role="status" data-testid={`superbot-pending-expired-${pending.id}`}>
          {t('superbot.pending.expired')}
        </p>
      ) : null}
    </article>
  )
}

// The single attachment slot inside an assistant bubble. Approval and pending
// decision cards live here so a decision always reads as part of the Anvi
// reply; task attachment cards share their own inline task bubble.
function BubbleAttachments({
  entries,
  pendings,
  now,
  pending,
  onDecide,
  onChoose,
  t,
  language,
}: {
  entries: BubbleChoiceEntry[]
  pendings: PendingBubbleEntry[]
  now: number
  pending: Record<string, boolean>
  onDecide: (approval: SuperbotSnapshot['approvals'][number], decision: ApprovalDecision) => void
  onChoose: (pending: SuperbotSnapshot['pending'][number], optionIndex: number) => void
  t: Translate
  language: Language
}) {
  if (entries.length === 0 && pendings.length === 0) return null
  return (
    <div className="sb-bubble-attachments" data-testid="superbot-bubble-attachments">
      {entries.map((entry) => (
        <ApprovalDecisionCard
          key={entry.approval.id}
          approval={entry.approval}
          now={now}
          pending={pending}
          selected={entry.selected}
          resolved={entry.resolved}
          expired={entry.expired}
          onDecide={onDecide}
          t={t}
          language={language}
        />
      ))}
      {pendings.map((entry) => (
        <PendingChoiceCard
          key={entry.pending.id}
          pending={entry.pending}
          selectedIndex={entry.selectedIndex}
          resolved={entry.resolved}
          expired={entry.expired}
          commandPending={Boolean(pending[`choose_pending:${entry.pending.id}`])}
          onChoose={onChoose}
          t={t}
        />
      ))}
      {entries.length > 0 ? (
        <p className="sb-hint">{t('superbot.approval.hint')}</p>
      ) : null}
      {pendings.length > 0 ? (
        <p className="sb-hint">{t('superbot.pending.hint')}</p>
      ) : null}
    </div>
  )
}

export default function SuperbotPage() {
  const { t, language } = useI18n()
  const [sendShortcut] = useSendShortcut()
  const [taskDebug] = useBoolPreference(PREF_SUPERBOT_TASK_DEBUG, false)
  const [snapshot, setSnapshot] = useState<SuperbotSnapshot | null>(null)
  const [loading, setLoading] = useState(true)
  const [readFailure, setReadFailure] = useState<ReadFailure | null>(null)
  const [actionFailure, setActionFailure] = useState<string | null>(null)
  const [pending, setPending] = useState<Record<string, boolean>>({})
  const [composer, setComposer] = useState('')
  const [attachments, setAttachments] = useState<ComposerAttachment[]>([])
  const [attachmentOpen, setAttachmentOpen] = useState(false)
  const [dropOverlay, setDropOverlay] = useState(false)
  const [now, setNow] = useState(() => Date.now())
  const [localChoices, setLocalChoices] = useState<Record<string, LocalChoice>>({})
  const [localPendingChoices, setLocalPendingChoices] = useState<Record<string, LocalPendingChoice>>({})
  const [sidebarTab, setSidebarTab] = useState<SidebarTab>('schedules')
  const [sidebarOpen, setSidebarOpen] = useState(false)
  const [sidebarRevision, setSidebarRevision] = useState(0)
  const [browserPaneOpen, setBrowserPaneOpen] = useState(false)
  const [railWidth, setRailWidthState] = useState(() => readSuperbotRailWidth())
  const [imagePreview, setImagePreview] = useState<SuperbotFileAttachment | null>(null)
  const [imagePreviewSrc, setImagePreviewSrc] = useState<string | null>(null)
  const [imagePreviewError, setImagePreviewError] = useState<string | null>(null)
  const [credentialOpen, setCredentialOpen] = useState<SuperbotCredentialAttachment | null>(null)
  const [credentialSaved, setCredentialSaved] = useState<SavedCredentialState>({})
  const [reactions, setReactions] = useState<ReactionMap>(() => readSuperbotReactions())
  const [messageMenu, setMessageMenu] = useState<MessageMenuTarget | null>(null)
  const [replyTarget, setReplyTarget] = useState<ReplyTarget | null>(null)
  const [notice, setNotice] = useState<string | null>(null)
  const [thinkingFrame, setThinkingFrame] = useState<ThinkingFrame | null>(null)
  const thinkingDisplayedRef = useRef<string | null>(null)
  const thinkingPendingRef = useRef<string | null>(null)
  const thinkingTimerRef = useRef<number | null>(null)
  const [streamingReply, setStreamingReply] = useState<StreamingReply | null>(null)
  const streamingReplyRef = useRef<StreamingReply | null>(null)
  const retiredStreamIdsRef = useRef<Set<string>>(new Set())
  const latestUserIdRef = useRef<string | null>(null)
  const streamingAcceptableRef = useRef(false)
  const imageCacheRef = useRef(new Map<string, Promise<string>>())
  const [browserTabs, setBrowserTabs] = useState<BrowserTabInfo[]>([])
  const [browserActiveId, setBrowserActiveId] = useState<string | null>(null)
  const [browserUrl, setBrowserUrl] = useState('')
  const browserTabsRef = useRef<BrowserTabInfo[]>([])
  const browserActiveIdRef = useRef<string | null>(null)
  const localTabSeqRef = useRef(0)
  browserTabsRef.current = browserTabs
  browserActiveIdRef.current = browserActiveId
  const composerRef = useRef('')
  const attachmentsRef = useRef<ComposerAttachment[]>([])
  const snapshotRef = useRef<SuperbotSnapshot | null>(null)
  composerRef.current = composer
  attachmentsRef.current = attachments
  snapshotRef.current = snapshot
  const caretTargetRef = useRef<number | null>(null)
  const attachmentDrawerRef = useRef<HTMLDivElement>(null)
  const composerPlusRef = useRef<HTMLButtonElement>(null)
  /** Last paste event's picture list, so a duplicated event cannot add twice. */
  const pasteGuardRef = useRef<{ key: string; at: number } | null>(null)
  /** True while the native host reports an OS file drag; DOM drop defers to it. */
  const nativeDragActiveRef = useRef(false)
  /** Short cooldown after a native drop so a DOM echo of the same gesture is ignored. */
  const nativeDropUntilRef = useRef(0)

  const setRailWidth = useCallback((width: number) => {
    setRailWidthState(width)
    writeSuperbotRailWidth(width)
  }, [])
  const bumpScheduleSidebar = useCallback(() => {
    setSidebarRevision((value) => value + 1)
  }, [])
  const scheduleInline = useScheduleInlineController(bumpScheduleSidebar)
  const anvi = useAnviUi()
  const anviRefresh = anvi.refresh
  const anviEvents = anvi.snapshot.events
  // A newly observed active subagent opens the right sidebar on the subagents
  // tab once. Each agent id is remembered, so snapshot refreshes and a manual
  // collapse never fight the user; terminal-only rows never open the sidebar.
  // When the browser pane owns the column the sidebar stays pending and shows
  // the subagents tab as soon as the browser pane closes.
  const autoOpenedSubagentsRef = useRef<Set<string>>(new Set())
  useEffect(() => {
    const fresh = anvi.snapshot.subagents.filter(
      (agent) => anviSubagentActive(agent) && !autoOpenedSubagentsRef.current.has(agent.agentId),
    )
    if (fresh.length === 0) return
    for (const agent of fresh) autoOpenedSubagentsRef.current.add(agent.agentId)
    setSidebarTab('agents')
    setSidebarOpen(true)
  }, [anvi.snapshot.subagents])
  const allCollabEvents = useMemo(() => selectTimelineCollabEvents(anviEvents), [anviEvents])
  // Collaboration/process cards are task-debug detail: the main conversation
  // keeps them out unless the reader explicitly enabled the preference. The
  // Activity panel still reads the full host event list from `anvi`.
  const timelineCollabEvents = useMemo(
    () => (taskDebug ? allCollabEvents : []),
    [allCollabEvents, taskDebug],
  )
  // One unified chronological timeline built from host timestamps and anchors:
  // cards stay at their original assistant reply even after later user or
  // assistant messages arrive, tasks interleave inline and echoes sit at their
  // real decision/message time.
  const timeline = useMemo(
    () =>
      snapshot
        ? buildSuperbotTimeline(snapshot, localChoices, localPendingChoices, timelineCollabEvents)
        : [],
    [snapshot, localChoices, localPendingChoices, timelineCollabEvents],
  )
  const openBrowserPane = useCallback(() => setBrowserPaneOpen(true), [])

  const downloadsByMessage = useMemo(() => {
    const map = new Map<string, SuperbotFileAttachment[]>()
    if (!snapshot) return map
    for (const task of snapshot.tasks) {
      const anchor = task.anchorMessageId
      if (typeof anchor !== 'string' || !anchor) continue
      for (const attachment of task.attachments ?? []) {
        if (
          attachment.kind !== 'file' &&
          attachment.kind !== 'html' &&
          attachment.kind !== 'image'
        ) {
          continue
        }
        const list = map.get(anchor) ?? []
        list.push(attachment)
        map.set(anchor, list)
      }
    }
    return map
  }, [snapshot])

  useEffect(() => {
    if (!notice) return
    const timer = window.setTimeout(() => setNotice(null), 5000)
    return () => window.clearTimeout(timer)
  }, [notice])

  const openMessageMenu = useCallback(
    (
      message: {
        id: string
        role: string
        text: string
        at: number
        attachments?: SuperbotMessage['attachments']
      },
      x: number,
      y: number,
      row: HTMLElement | null,
    ) => {
      if (message.role !== 'user' && message.role !== 'assistant' && message.role !== 'followup') {
        return
      }
      const userDownloads: SuperbotFileAttachment[] =
        message.role === 'user'
          ? (message.attachments ?? [])
              .filter((attachment) => attachment.kind === 'file')
              .map((attachment) => ({
                kind: 'file' as const,
                name: attachment.name,
                path: attachment.path,
                typeLabel: '',
                ...(attachment.bytes !== undefined ? { bytes: attachment.bytes } : {}),
              }))
          : []
      setMessageMenu({
        messageId: message.id,
        role: message.role,
        text: message.text,
        at: message.at,
        x,
        y,
        selectedText: selectedTextInRow(row),
        downloads:
          message.role === 'user' ? userDownloads : (downloadsByMessage.get(message.id) ?? []),
      })
    },
    [downloadsByMessage],
  )
  const closeMessageMenu = useCallback(() => setMessageMenu(null), [])
  const showNotice = useCallback((message: string) => setNotice(message), [])
  const toggleReaction = useCallback((messageId: string, emoji: string) => {
    setReactions((current) => {
      const existing = current[messageId] ?? []
      const nextList = existing.includes(emoji)
        ? existing.filter((item) => item !== emoji)
        : [...existing, emoji]
      const next: ReactionMap = { ...current }
      if (nextList.length === 0) delete next[messageId]
      else next[messageId] = nextList
      writeSuperbotReactions(next)
      return next
    })
  }, [])
  const downloadAttachment = useCallback(
    async (attachment: SuperbotFileAttachment) => {
      if (!attachment.path.trim()) {
        setActionFailure(t('superbot.attachment.file.missing'))
        return
      }
      try {
        const savedPath = await invokeHost<string>('path_download', { path: attachment.path })
        setNotice(t('superbot.download.saved', { path: savedPath }))
      } catch (cause) {
        setNotice(t('superbot.download.failed', { message: describeSuperbotError(cause) }))
      }
    },
    [t],
  )

  const textareaRef = useRef<HTMLTextAreaElement>(null)
  const beginReply = useCallback((target: MessageMenuTarget) => {
    setReplyTarget({
      messageId: target.messageId,
      role: target.role,
      snippet: replySnippet(target.text),
    })
    textareaRef.current?.focus()
  }, [])
  // IME composition state: Enter inside a composition confirms candidate text
  // and must never send or clear the draft.
  const composingRef = useRef(false)
  const sizerRef = useRef<HTMLDivElement>(null)
  const streamRef = useRef<HTMLDivElement>(null)
  const streamInnerRef = useRef<HTMLDivElement>(null)
  const sidebarToggleRef = useRef<HTMLButtonElement>(null)

  useAutoGrow(textareaRef, sizerRef, composer)

  // React rewrites the textarea value, which parks the caret at the end. An
  // attachment token insert leaves it right after the inserted token instead.
  useLayoutEffect(() => {
    const target = caretTargetRef.current
    if (target === null) return
    caretTargetRef.current = null
    const field = textareaRef.current
    if (!field) return
    field.focus()
    field.setSelectionRange(target, target)
  }, [composer])

  const mountedRef = useRef(true)
  const seqRef = useRef(0)
  const appliedSeqRef = useRef(0)
  const hasSnapshotRef = useRef(false)
  const pendingRef = useRef<Set<string>>(new Set())
  const localChoicesRef = useRef<Record<string, LocalChoice>>({})
  const localPendingChoicesRef = useRef<Record<string, LocalPendingChoice>>({})
  const lastCommandErrorRef = useRef<string | null>(null)

  const retireStreamId = useCallback((streamId: string | null | undefined) => {
    if (!streamId) return
    const retired = retiredStreamIdsRef.current
    retired.add(streamId)
    if (retired.size > 64) {
      const oldest = retired.values().next().value
      if (oldest !== undefined) retired.delete(oldest)
    }
  }, [])

  const commitStreamingDraft = useCallback((next: StreamingReply | null) => {
    if (streamingReplyRef.current === next) return
    streamingReplyRef.current = next
    setStreamingReply(next)
  }, [])

  const clearStreamingDraft = useCallback(() => {
    const current = streamingReplyRef.current
    if (current) retireStreamId(current.streamId)
    commitStreamingDraft(null)
  }, [commitStreamingDraft, retireStreamId])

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
    const hadSnapshot = hasSnapshotRef.current
    if (!hadSnapshot) setLoading(true)
    try {
      const next = await loadSuperbotSnapshot()
      if (!mountedRef.current) return
      commitSnapshot(token, next)
      setLoading(false)
      if (hadSnapshot) setSidebarRevision((value) => value + 1)
      anviRefresh()
    } catch (error) {
      if (!mountedRef.current || token < appliedSeqRef.current) return
      appliedSeqRef.current = token
      setReadFailure({ kind: 'error', message: describeSuperbotError(error) })
      setLoading(false)
    }
  }, [commitSnapshot, anviRefresh])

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

  useEffect(() => {
    if (!isTauriHost()) return
    let disposed = false
    let stop: (() => void) | null = null
    void subscribeSuperbotStream((event) => {
      if (disposed) return
      const retired = retiredStreamIdsRef.current
      if (retired.has(event.streamId)) return
      const active = streamingReplyRef.current
      if (!event.done) {
        if (!event.text) return
        if (!streamingAcceptableRef.current) return
        const expectedUserId = latestUserIdRef.current
        if (expectedUserId === null) return
        if (event.messageId && event.messageId !== expectedUserId) return
      }
      const update = reduceStreamingReply(active, event)
      if (update.retire) retireStreamId(update.retire)
      if (update.next !== active) commitStreamingDraft(update.next)
    })
      .then((unsubscribe) => {
        if (disposed) unsubscribe()
        else stop = unsubscribe
      })
      .catch(() => {
        // Hosts without the stream bridge still render the final snapshot.
      })
    return () => {
      disposed = true
      stop?.()
    }
  }, [commitStreamingDraft, retireStreamId])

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
        lastCommandErrorRef.current = null
        if (mountedRef.current) {
          commitSnapshot(token, next)
          setActionFailure(null)
        }
        return true
      } catch (error) {
        const message = describeSuperbotError(error)
        lastCommandErrorRef.current = message
        if (mountedRef.current) setActionFailure(message)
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

  // Sidebar commands share the page command path (snapshot commit, pending and
  // error tracking) but report the host error back to the sidebar panel so it
  // can surface it locally without leaking command payloads.
  const runSidebarCommand = useCallback<SidebarCommand>(
    async (key, command) => {
      const ok = await sendCommand(key, command)
      if (ok) return { ok: true }
      return { ok: false, message: lastCommandErrorRef.current ?? '' }
    },
    [sendCommand],
  )

  const decideApproval = useCallback(
    async (
      attachTo: string,
      approval: SuperbotSnapshot['approvals'][number],
      decision: ApprovalDecision,
    ) => {
      const id = approval.id
      const key = `decide:${id}`
      if (localChoicesRef.current[id] || pendingRef.current.has(key)) return
      localChoicesRef.current = {
        ...localChoicesRef.current,
        [id]: { approval: { ...approval }, decision, attachTo, phase: 'pending' },
      }
      if (mountedRef.current) setLocalChoices(localChoicesRef.current)
      const ok = await sendCommand(key, {
        type: 'decide',
        id,
        approve: decision === 'approve',
      })
      if (!mountedRef.current) return
      const current = localChoicesRef.current[id]
      if (ok) {
        if (current) {
          localChoicesRef.current = {
            ...localChoicesRef.current,
            [id]: { ...current, phase: 'selected' },
          }
          setLocalChoices(localChoicesRef.current)
        }
        return
      }
      const next = { ...localChoicesRef.current }
      delete next[id]
      localChoicesRef.current = next
      setLocalChoices(next)
    },
    [sendCommand],
  )

  const choosePending = useCallback(
    async (item: SuperbotSnapshot['pending'][number], optionIndex: number) => {
      const id = item.id
      const key = `choose_pending:${id}`
      if (localPendingChoicesRef.current[id] || pendingRef.current.has(key)) return
      lastCommandErrorRef.current = null
      localPendingChoicesRef.current = {
        ...localPendingChoicesRef.current,
        [id]: { pending: { ...item }, selectedIndex: optionIndex, phase: 'pending', expired: false },
      }
      if (mountedRef.current) setLocalPendingChoices(localPendingChoicesRef.current)
      const ok = await sendCommand(key, { type: 'choose_pending', id, optionIndex })
      if (!mountedRef.current) return
      const current = localPendingChoicesRef.current[id]
      if (ok) {
        if (current) {
          localPendingChoicesRef.current = {
            ...localPendingChoicesRef.current,
            [id]: { ...current, phase: 'selected' },
          }
          setLocalPendingChoices(localPendingChoicesRef.current)
        }
        return
      }
      const message = lastCommandErrorRef.current ?? ''
      if (/不存在|已处理|已选择|已失效|expired|not found/i.test(message)) {
        localPendingChoicesRef.current = {
          ...localPendingChoicesRef.current,
          [id]: { pending: { ...item }, selectedIndex: -1, phase: 'selected', expired: true },
        }
        setLocalPendingChoices(localPendingChoicesRef.current)
        return
      }
      const next = { ...localPendingChoicesRef.current }
      delete next[id]
      localPendingChoicesRef.current = next
      setLocalPendingChoices(next)
    },
    [sendCommand],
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

  const loadAttachmentImage = useCallback((path: string): Promise<string> => {
    if (!path.trim()) return Promise.reject(new Error('missing attachment path'))
    const cached = imageCacheRef.current.get(path)
    if (cached) return cached
    const request = readImagePreview(path)
    imageCacheRef.current.set(path, request)
    request.catch(() => {
      imageCacheRef.current.delete(path)
    })
    return request
  }, [])

  const openCredentialRequest = useCallback(
    (attachment: SuperbotCredentialAttachment) => {
      if (attachment.resolvedAt !== null) return
      setCredentialOpen(attachment)
    },
    [],
  )

  const onCredentialSaved = useCallback(
    (result: SuperbotCredentialResult) => {
      setCredentialSaved((current) => ({
        ...current,
        [result.requestId]: {
          savedAt: result.savedAt,
          savedFields: result.savedFields,
        },
      }))
      setCredentialOpen(null)
      void refresh()
    },
    [refresh],
  )

  const openAttachmentHtml = useCallback(
    async (attachment: SuperbotFileAttachment) => {
      if (!attachment.path.trim()) {
        setActionFailure(t('superbot.attachment.file.missing'))
        return
      }
      try {
        const url = await browserOpenFile(attachment.path)
        setBrowserPaneOpen(true)
        const next = typeof url === 'string' ? url : ''
        if (next) openLocalBrowserUrl(next)
        if (browserPaneMode() === 'native') {
          void fetchBrowserTabs()
            .then((state) => {
              applyBrowserTabs(state)
            })
            .catch(() => undefined)
        }
      } catch (cause) {
        setActionFailure(describeSuperbotError(cause))
      }
    },
    [applyBrowserTabs, openLocalBrowserUrl, t],
  )

  const runAttachmentPathCommand = useCallback(
    async (command: 'path_open' | 'path_reveal', attachment: SuperbotFileAttachment) => {
      if (!attachment.path.trim()) {
        setActionFailure(t('superbot.attachment.file.missing'))
        return
      }
      try {
        await invokeHost<void>(command, { path: attachment.path })
      } catch (cause) {
        setActionFailure(describeSuperbotError(cause))
      }
    },
    [t],
  )

  useEffect(() => {
    if (!imagePreview) {
      setImagePreviewSrc(null)
      setImagePreviewError(null)
      return
    }
    let active = true
    setImagePreviewSrc(null)
    setImagePreviewError(null)
    void loadAttachmentImage(imagePreview.path)
      .then((src) => {
        if (active) setImagePreviewSrc(src)
      })
      .catch((cause: unknown) => {
        if (active) setImagePreviewError(describeSuperbotError(cause))
      })
    return () => {
      active = false
    }
  }, [imagePreview, loadAttachmentImage])

  useEffect(() => {
    if (!imagePreview) return
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return
      event.preventDefault()
      setImagePreview(null)
    }
    document.addEventListener('keydown', onKeyDown)
    return () => document.removeEventListener('keydown', onKeyDown)
  }, [imagePreview])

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

  const approvalCount = snapshot?.approvals.length ?? 0
  useEffect(() => {
    if (approvalCount === 0) return
    setNow(Date.now())
    const timer = window.setInterval(() => setNow(Date.now()), 1000)
    return () => window.clearInterval(timer)
  }, [approvalCount])

  // Only the disabled welcome CTA uses this page-level toggle; enabling and
  // disabling once running live in 设置 → Anvi.
  const toggleEnabled = () => {
    if (!snapshot || pendingRef.current.has('enable')) return
    void sendCommand('enable', { type: 'configure', enabled: !snapshot.enabled })
  }

  const updateComposer = useCallback((value: string) => {
    composerRef.current = value
    setComposer(value)
  }, [])

  const updateAttachments = useCallback((next: ComposerAttachment[]) => {
    attachmentsRef.current = next
    setAttachments(next)
  }, [])

  // Caret range for token insertion. A picker leaves the textarea blurred, so
  // the last selection is read from the field itself; drops and pastes use the
  // caret only while the field owns focus and otherwise append at the end.
  const caretRange = useCallback((preferCaret: boolean) => {
    const length = composerRef.current.length
    const field = textareaRef.current
    if (!field) return { start: length, end: length }
    if (!preferCaret && document.activeElement !== field) return { start: length, end: length }
    const start = Math.max(0, Math.min(field.selectionStart ?? length, length))
    const end = Math.max(start, Math.min(field.selectionEnd ?? start, length))
    return { start, end }
  }, [])

  const attachPaths = useCallback(
    (paths: string[], kind: 'file' | 'dir', options: { preferCaret?: boolean } = {}) => {
      if (snapshotRef.current?.enabled !== true) return
      const current = attachmentsRef.current
      const next = [...current]
      const tokens: string[] = []
      let overflow = false
      for (const raw of paths) {
        const path = raw.trim()
        if (!path) continue
        const name = attachmentNameFromPath(path)
        const image = kind === 'file' && isImageAttachment({ path, name })
        const index = next.findIndex((item) => item.path === path)
        if (index >= 0) {
          // Re-picking a path updates its metadata without duplicating the chip
          // or inserting a second token.
          next[index] = { ...next[index], name, kind, image }
          continue
        }
        if (next.length >= MAX_COMPOSER_ATTACHMENTS) {
          overflow = true
          continue
        }
        const label = nextAttachmentAlias(
          { path, name, kind },
          next.map((item) => ({ alias: item.label })),
          language,
        )
        next.push({ id: `composer:${path}`, kind, name, path, label, image })
        tokens.push(label)
      }
      updateAttachments(next)
      if (overflow) setActionFailure(t('superbot.composer.limit'))
      if (tokens.length > 0) {
        const { start, end } = caretRange(options.preferCaret !== false)
        const inserted = insertAttachmentTokens(composerRef.current, start, end, tokens)
        caretTargetRef.current = inserted.caret
        updateComposer(inserted.value)
      }
    },
    [caretRange, language, t, updateAttachments, updateComposer],
  )

  const removeAttachment = useCallback(
    (id: string) => {
      const current = attachmentsRef.current
      const target = current.find((item) => item.id === id)
      if (!target) return
      updateAttachments(current.filter((item) => item.id !== id))
      if (composerRef.current.includes(target.label)) {
        updateComposer(removeAttachmentToken(composerRef.current, target.label))
      }
      textareaRef.current?.focus()
    },
    [updateAttachments, updateComposer],
  )

  const pasteImages = useCallback(
    async (files: File[]) => {
      if (snapshotRef.current?.enabled !== true) return
      const now = Date.now()
      const signature = pasteSignature(files)
      const last = pasteGuardRef.current
      // Some macOS webviews dispatch the same clipboard paste twice; ignore
      // the echo while a deliberate second paste after the window works.
      if (last && last.key === signature && now - last.at < 400) return
      pasteGuardRef.current = { key: signature, at: now }
      if (attachmentsRef.current.length >= MAX_COMPOSER_ATTACHMENTS) {
        pasteGuardRef.current = null
        setActionFailure(t('superbot.composer.limit'))
        return
      }
      try {
        const paths = await savePastedImages(files)
        if (snapshotRef.current?.enabled !== true) return
        attachPaths(paths, 'file', { preferCaret: true })
        textareaRef.current?.focus()
      } catch (cause) {
        pasteGuardRef.current = null
        setActionFailure(describeSuperbotError(cause))
      }
    },
    [attachPaths, t],
  )

  const onComposerPaste = (event: ReactClipboardEvent<HTMLTextAreaElement>) => {
    if (snapshotRef.current?.enabled !== true) return
    const clipboard = event.clipboardData
    if (!clipboard) return
    const files = pastedImageFiles(
      Array.from(clipboard.items ?? []).map((item) => ({
        kind: item.kind,
        type: item.type,
        getAsFile: () => item.getAsFile(),
      })),
    )
    // Only a picture paste is ours; text pasting stays the field's job.
    if (files.length === 0) return
    event.preventDefault()
    void pasteImages(files)
  }

  const addFilesFromPicker = useCallback(async () => {
    setAttachmentOpen(false)
    if (snapshotRef.current?.enabled !== true) return
    if (attachmentsRef.current.length >= MAX_COMPOSER_ATTACHMENTS) {
      setActionFailure(t('superbot.composer.limit'))
      return
    }
    try {
      const picked = await pickWorkspaceFiles()
      if (picked.length > 0) {
        attachPaths(picked, 'file', { preferCaret: true })
        textareaRef.current?.focus()
      }
    } catch (cause) {
      setActionFailure(describeSuperbotError(cause))
    }
  }, [attachPaths, t])

  const addDirFromPicker = useCallback(async () => {
    setAttachmentOpen(false)
    if (snapshotRef.current?.enabled !== true) return
    if (attachmentsRef.current.length >= MAX_COMPOSER_ATTACHMENTS) {
      setActionFailure(t('superbot.composer.limit'))
      return
    }
    try {
      const picked = await pickWorkspace()
      if (picked) {
        attachPaths([picked], 'dir', { preferCaret: true })
        textareaRef.current?.focus()
      }
    } catch (cause) {
      setActionFailure(describeSuperbotError(cause))
    }
  }, [attachPaths, t])

  const attachNativeDrop = useCallback(
    async (paths: string[]) => {
      if (snapshotRef.current?.enabled !== true || paths.length === 0) return
      const classified = await Promise.all(
        paths.map(async (path) => {
          try {
            const canonical = await ensureWorkspace(path)
            return {
              path: typeof canonical === 'string' && canonical.trim() ? canonical : path,
              kind: 'dir' as const,
            }
          } catch {
            return { path, kind: 'file' as const }
          }
        }),
      )
      if (snapshotRef.current?.enabled !== true) return
      for (const item of classified) {
        attachPaths([item.path], item.kind, { preferCaret: false })
      }
    },
    [attachPaths],
  )

  // Native Tauri file drops arrive as host events; the overlay mirrors the DOM
  // drag state and the drop handler receives real absolute paths.
  useEffect(() => {
    if (!snapshot?.enabled || !isTauriHost()) {
      if (!snapshot?.enabled) {
        nativeDragActiveRef.current = false
        setDropOverlay(false)
      }
      return
    }
    let disposed = false
    const stops: Array<() => void> = []
    const subscribe = (event: string, handler: (payload: unknown) => void) => {
      void listenHost<unknown>(event, handler)
        .then((unsubscribe) => {
          if (disposed) unsubscribe()
          else stops.push(unsubscribe)
        })
        .catch(() => undefined)
    }
    const showNativeDrag = () => {
      if (snapshotRef.current?.enabled !== true) return
      nativeDragActiveRef.current = true
      setDropOverlay(true)
    }
    const hideNativeDrag = () => {
      nativeDragActiveRef.current = false
      setDropOverlay(false)
    }
    subscribe('tauri://drag-enter', showNativeDrag)
    subscribe('tauri://drag-over', showNativeDrag)
    subscribe('tauri://drag-leave', hideNativeDrag)
    subscribe('tauri://drag-drop', (payload) => {
      hideNativeDrag()
      nativeDropUntilRef.current = Date.now() + 500
      void attachNativeDrop(nativeDragPaths(payload)).catch((cause: unknown) => {
        if (snapshotRef.current?.enabled === true) setActionFailure(describeSuperbotError(cause))
      })
    })
    return () => {
      disposed = true
      for (const stop of stops) stop()
    }
  }, [attachNativeDrop, snapshot?.enabled])

  // The "+" drawer dismisses on an outside press or Escape; presses on the
  // button that opened it are left to its own toggle.
  useEffect(() => {
    if (!attachmentOpen) return
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return
      event.preventDefault()
      setAttachmentOpen(false)
      composerPlusRef.current?.focus()
    }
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
    document.addEventListener('keydown', onKeyDown)
    document.addEventListener('pointerdown', onOutside, true)
    document.addEventListener('mousedown', onOutside, true)
    return () => {
      document.removeEventListener('keydown', onKeyDown)
      document.removeEventListener('pointerdown', onOutside, true)
      document.removeEventListener('mousedown', onOutside, true)
    }
  }, [attachmentOpen])

  useEffect(() => {
    if (!attachmentOpen) return
    if (!snapshot?.enabled || attachments.length >= MAX_COMPOSER_ATTACHMENTS) {
      setAttachmentOpen(false)
    }
  }, [attachmentOpen, snapshot?.enabled, attachments.length])

  const onPageDragEnter = (event: ReactDragEvent<HTMLElement>) => {
    if (!dragHasFiles(event)) return
    event.preventDefault()
    if (snapshotRef.current?.enabled !== true) return
    setDropOverlay(true)
  }

  const onPageDragOver = (event: ReactDragEvent<HTMLElement>) => {
    if (!dragHasFiles(event)) return
    event.preventDefault()
    if (event.dataTransfer) event.dataTransfer.dropEffect = 'copy'
    if (snapshotRef.current?.enabled !== true) return
    setDropOverlay(true)
  }

  const onPageDragLeave = (event: ReactDragEvent<HTMLElement>) => {
    const related = event.relatedTarget as Node | null
    if (related && event.currentTarget.contains(related)) return
    setDropOverlay(false)
  }

  const onPageDrop = (event: ReactDragEvent<HTMLElement>) => {
    const files = Array.from(event.dataTransfer?.files ?? [])
    // A file drop always carries `Files` in types; files alone are still enough
    // to accept it (some webviews and tests omit types).
    if (!dragHasFiles(event) && files.length === 0) return
    event.preventDefault()
    setDropOverlay(false)
    if (snapshotRef.current?.enabled !== true) return
    // The native Tauri drop carries the real paths for the same gesture.
    if (nativeDragActiveRef.current || Date.now() < nativeDropUntilRef.current) return
    if (files.length === 0) return
    const images = pastedImageFiles(
      files.map((file) => ({
        kind: 'file',
        type: file.type,
        getAsFile: () => file,
      })),
    )
    const otherCount = files.filter(
      (file) => !PASTED_IMAGE_TYPES.includes((file.type ?? '').toLowerCase()),
    ).length
    void (async () => {
      if (images.length > 0) {
        if (attachmentsRef.current.length >= MAX_COMPOSER_ATTACHMENTS) {
          setActionFailure(t('superbot.composer.limit'))
        } else {
          try {
            const paths = await savePastedImages(images)
            if (snapshotRef.current?.enabled !== true) return
            attachPaths(paths, 'file', { preferCaret: false })
          } catch (cause) {
            setActionFailure(describeSuperbotError(cause))
          }
        }
      }
      if (otherCount > 0) setActionFailure(t('superbot.composer.dropNoPath'))
    })()
  }

  const sendDraft = async () => {
    // A submit while an IME composition is active is never a send.
    if (composingRef.current || snapshotRef.current?.enabled !== true) return
    if (pendingRef.current.has('send')) return
    const currentAttachments = attachmentsRef.current
    if (!composerRef.current.trim() && currentAttachments.length === 0) return
    const quote = replyTarget
      ? `${t('superbot.reply.quote', {
          role: t(ROLE_KEYS[replyTarget.role]),
          snippet: replyTarget.snippet,
        })}\n\n`
      : ''
    const text = `${quote}${composerRef.current}`
    const command: SuperbotCommand = {
      type: 'send',
      text,
      attachments: currentAttachments.map(({ kind, path, label }) => ({ kind, path, label })),
    }
    const ok = await sendCommand('send', command)
    if (ok && mountedRef.current) {
      updateAttachments([])
      updateComposer('')
      setAttachmentOpen(false)
      setReplyTarget(null)
      pasteGuardRef.current = null
    }
  }

  const onComposerCompositionStart = () => {
    composingRef.current = true
  }

  const onComposerCompositionEnd = () => {
    composingRef.current = false
  }

  const submitComposer = (event: FormEvent) => {
    event.preventDefault()
    if (composingRef.current) return
    void sendDraft()
  }

  const onComposerKeyDown = (event: ReactKeyboardEvent<HTMLTextAreaElement>) => {
    if (event.key !== 'Enter') return
    if (event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229 || composingRef.current) {
      return
    }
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

  const pickStarter = (key: MessageKey) => {
    updateComposer(t(key))
    textareaRef.current?.focus()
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
  // The utility sidebar shares the right column with the host-owned browser
  // pane: a live/opened browser replaces it and closing the pane brings it back.
  const showSidebar = !showBrowserPane && sidebarOpen
  const layoutClass = `sb-layout${showBrowserPane ? ' has-browser' : showSidebar ? ' has-side' : ''}`
  const layoutStyle = { '--sb-rail-w': `${railWidth}px` } as CSSProperties
  const railResizer = <SuperbotRailResizer width={railWidth} onResize={setRailWidth} />

  const collapseSidebar = () => {
    setSidebarOpen(false)
    sidebarToggleRef.current?.focus()
  }

  const showEmptyWelcome =
    snapshot?.enabled === true &&
    snapshot.messages.length === 0 &&
    snapshot.tasks.length === 0 &&
    snapshot.approvals.length === 0 &&
    snapshot.pending.length === 0 &&
    snapshot.pendingHistory.length === 0 &&
    timelineCollabEvents.length === 0 &&
    Object.keys(localChoices).length === 0 &&
    Object.keys(localPendingChoices).length === 0

  // A single quiet emoji + dot placeholder stands at the tail after the latest
  // user message while a turn is still busy. The emoji reflects the host's
  // current live operation; no tool, action, thought or search-process text is
  // exposed. It disappears as soon as the next assistant reply lands, the bot
  // settles, is disabled or the read errors.
  const lastUserIndex = snapshot
    ? snapshot.messages.reduce((index, message, at) => (message.role === 'user' ? at : index), -1)
    : -1
  const assistantAfterUser =
    snapshot !== null &&
    lastUserIndex >= 0 &&
    snapshot.messages.slice(lastUserIndex + 1).some((message) => message.role === 'assistant')
  const showThinking =
    snapshot?.enabled === true &&
    snapshot.busy &&
    readFailure === null &&
    lastUserIndex >= 0 &&
    !assistantAfterUser
  const lastUserMessage =
    snapshot !== null && lastUserIndex >= 0 ? (snapshot.messages[lastUserIndex] ?? null) : null
  // A processing pill belongs to the newest user turn. Legacy hosts without a
  // message id fall back to its stable index/timestamp so it still keys cleanly.
  const thinkingTargetKey = lastUserMessage
    ? lastUserMessage.id || `user-${lastUserIndex}-${lastUserMessage.at}`
    : null
  // Live busy events win over the snapshot while this turn is busy; any turn
  // change or settle clears them so the next turn starts clean from snapshot.
  const liveBusyOverride = useLiveBusyOperation(
    showThinking ? thinkingTargetKey : null,
    showThinking && snapshot !== null ? busyOperation(snapshot) : null,
  )
  const busyEmoji =
    showThinking && snapshot !== null
      ? busyOperationEmoji(snapshot, liveBusyOverride)
      : BUSY_OPERATION_EMOJI.thinking
  // Only the live newest user turn may display a streaming draft; refreshed
  // refs let async stream events reject stale/older-turn deltas fail-closed.
  const latestUserId = lastUserMessage ? lastUserMessage.id || null : null
  latestUserIdRef.current = latestUserId
  streamingAcceptableRef.current = showThinking && latestUserId !== null
  const visibleStreamingReply =
    streamingReply &&
    streamingReply.text.length > 0 &&
    showThinking &&
    latestUserId !== null &&
    (!streamingReply.messageId || streamingReply.messageId === latestUserId)
      ? streamingReply
      : null

  // Muse-style replacement: when a follow-up user message lands while the turn
  // is still busy, the pill of the previous turn leaves first and a fresh pill
  // keyed by the newest user message enters in its place. Repeated follow-ups
  // retarget the single pending timer, so only the latest key ever enters and
  // no stale timer survives. Settling, disabling, read failures and unmount
  // drop the pending timer instead of animating a turn that no longer exists.
  useLayoutEffect(() => {
    if (!showThinking || !thinkingTargetKey) {
      if (thinkingTimerRef.current !== null) {
        window.clearTimeout(thinkingTimerRef.current)
        thinkingTimerRef.current = null
      }
      thinkingDisplayedRef.current = null
      thinkingPendingRef.current = null
      setThinkingFrame((current) => (current === null ? current : null))
      return
    }
    const displayed = thinkingDisplayedRef.current
    if (displayed === null) {
      thinkingDisplayedRef.current = thinkingTargetKey
      thinkingPendingRef.current = null
      setThinkingFrame((current) =>
        current && current.key === thinkingTargetKey && current.phase === 'entering'
          ? current
          : { key: thinkingTargetKey, phase: 'entering' },
      )
      return
    }
    if (displayed === thinkingTargetKey) return
    thinkingPendingRef.current = thinkingTargetKey
    setThinkingFrame((current) =>
      current && current.key === displayed && current.phase === 'leaving'
        ? current
        : { key: displayed, phase: 'leaving' },
    )
    if (thinkingTimerRef.current !== null) return
    thinkingTimerRef.current = window.setTimeout(() => {
      thinkingTimerRef.current = null
      const next = thinkingPendingRef.current
      if (!next) return
      thinkingPendingRef.current = null
      thinkingDisplayedRef.current = next
      setThinkingFrame({ key: next, phase: 'entering' })
    }, THINKING_REPLACE_EXIT_MS)
  }, [showThinking, thinkingTargetKey])

  useEffect(
    () => () => {
      if (thinkingTimerRef.current !== null) {
        window.clearTimeout(thinkingTimerRef.current)
        thinkingTimerRef.current = null
      }
    },
    [],
  )

  // A draft never outlives its scope: settling, a new/steered user message,
  // an assistant snapshot, disabling or a read failure retires and clears it.
  useEffect(() => {
    const current = streamingReplyRef.current
    if (!current) return
    if (!streamingAcceptableRef.current) {
      clearStreamingDraft()
      return
    }
    const latest = latestUserIdRef.current
    if (current.messageId && latest && current.messageId !== latest) {
      clearStreamingDraft()
    }
  }, [snapshot, readFailure, clearStreamingDraft])

  // The conversation follows new work while the reader stays near the tail;
  // scrolling up into history leaves the position alone. The key refreshes the
  // follow on content/layout changes whose height cannot be known in jsdom;
  // the hook also observes real layout with ResizeObserver and rAF.
  const streamContentKey = [
    snapshot ? (snapshot.enabled ? 'on' : 'off') : 'loading',
    snapshot?.busy ? 'busy' : 'idle',
    showThinking ? 'thinking' : 'settled',
    thinkingFrame ? `${thinkingFrame.key}:${thinkingFrame.phase}` : 'none',
    visibleStreamingReply
      ? `stream:${visibleStreamingReply.streamId}:${visibleStreamingReply.text.length}`
      : 'nostream',
    taskDebug ? 'debug' : 'plain',
    layoutClass,
    railWidth,
  ].join(':')
  const {
    showJump,
    onScroll: onStreamScroll,
    onWheel: onStreamWheel,
    onTouchStart: onStreamTouchStart,
    onTouchMove: onStreamTouchMove,
    onPointerDown: onStreamPointerDown,
    jumpToLatest,
  } = useStreamFollowScroll({
    streamRef,
    innerRef: streamInnerRef,
    enabled,
    contentKey: streamContentKey,
    revision: timeline,
  })
  const taskGroupCount = timeline.filter((entry) => entry.kind === 'tasks').length
  const syntheticApprovalCount = timeline.filter(
    (entry) => entry.kind === 'synthetic' && entry.approvals.length > 0,
  ).length
  const syntheticPendingCount = timeline.filter(
    (entry) => entry.kind === 'synthetic' && entry.approvals.length === 0,
  ).length

  const composerHasDraft = composer.trim().length > 0 || attachments.length > 0
  const stopMode = snapshot?.enabled === true && snapshot.busy && !composerHasDraft

  const messageContextMenuProps = (message: SuperbotMessage) => ({
    onContextMenu: (event: ReactMouseEvent<HTMLDivElement>) => {
      event.preventDefault()
      const row = event.currentTarget.closest('.sb-message') as HTMLElement | null
      openMessageMenu(message, event.clientX, event.clientY, row)
    },
  })

  const renderMessageMore = (message: SuperbotMessage) => (
    <div className="sb-message-more-row">
      <button
        type="button"
        className="sb-message-more"
        data-testid={`superbot-message-more-${message.id}`}
        aria-label={t('superbot.menu.open')}
        title={t('superbot.menu.open')}
        aria-haspopup="menu"
        onMouseDown={(event) => event.preventDefault()}
        onClick={(event) => {
          event.stopPropagation()
          const row = event.currentTarget.closest('.sb-message') as HTMLElement | null
          const rect = event.currentTarget.getBoundingClientRect()
          openMessageMenu(message, rect.left, rect.bottom + 4, row)
        }}
      >
        <Icon name="more" size={14} />
      </button>
    </div>
  )

  const renderMessageReactions = (message: SuperbotMessage) => {
    const emojis = reactions[message.id] ?? []
    if (emojis.length === 0) return null
    return (
      <div
        className="sb-message-reactions"
        data-testid={`superbot-message-reactions-${message.id}`}
      >
        {emojis.map((emoji) => (
          <button
            key={emoji}
            type="button"
            className="sb-reaction-pill"
            data-testid={`superbot-message-reaction-${message.id}-${emoji}`}
            aria-label={t('superbot.reaction.remove', { emoji })}
            title={t('superbot.reaction.remove', { emoji })}
            onClick={() => toggleReaction(message.id, emoji)}
          >
            {emoji}
          </button>
        ))}
      </div>
    )
  }

  const pageState = snapshot
    ? readFailure
      ? 'stale'
      : snapshot.enabled
        ? 'enabled'
        : 'disabled'
    : readFailure
      ? 'error'
      : 'loading'

  const staleAlert =
    snapshot !== null && readFailure !== null ? (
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
    ) : null

  const actionAlert =
    actionFailure !== null ? (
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
    ) : null

  const renderTimelineEntry = (entry: TimelineEntry) => {
    if (entry.kind === 'compaction') {
      const compaction = entry.compaction
      const clock = formatClock(compaction.at, language)
      const dateTime = Number.isFinite(compaction.at)
        ? new Date(compaction.at).toISOString()
        : undefined
      return (
        <li
          key={entry.key}
          data-timeline-key={entry.key}
          className="sb-compaction-marker"
          data-role="compaction"
          data-trigger={compaction.trigger}
          data-compaction-id={compaction.id}
          data-testid="superbot-compaction-marker"
        >
          <span className="sb-compaction-line" aria-hidden="true" />
          <span className="sb-compaction-label">
            <Icon name="archive" size={12} />
            <span>
              {t(
                compaction.trigger === 'manual'
                  ? 'superbot.compaction.manual'
                  : 'superbot.compaction.auto',
                { count: compaction.coveredMessages },
              )}
            </span>
            <time className="sb-compaction-time" dateTime={dateTime}>
              {clock}
            </time>
          </span>
          <span className="sb-compaction-line" aria-hidden="true" />
        </li>
      )
    }
    if (entry.kind === 'echo') {
      const echo = entry.echo
      if (echo.kind === 'approval') {
        return (
          <li
            key={entry.key}
            data-timeline-key={entry.key}
            className="sb-message sb-message-user"
            data-role="user"
            data-source={echo.source}
            data-local={echo.source === 'local' ? 'true' : undefined}
            data-testid={`superbot-choice-echo-${echo.id}`}
          >
            <div className="sb-bubble-wrap">
              <span className="sb-sr-only sb-role">{t(ROLE_KEYS.user)}</span>
              <div className="sb-bubble sb-bubble-user">
                <p className="sb-message-text selectable">
                  {t(
                    echo.selected === 'approve'
                      ? 'superbot.approval.approve'
                      : 'superbot.approval.reject',
                  )}
                </p>
              </div>
            </div>
          </li>
        )
      }
      return (
        <li
          key={entry.key}
          data-timeline-key={entry.key}
          className="sb-message sb-message-user"
          data-role="user"
          data-source="local"
          data-local="true"
          data-testid={`superbot-pending-echo-${echo.id}`}
        >
          <div className="sb-bubble-wrap">
            <span className="sb-sr-only sb-role">{t(ROLE_KEYS.user)}</span>
            <div className="sb-bubble sb-bubble-user">
              <p className="sb-message-text selectable">{echo.text}</p>
            </div>
          </div>
        </li>
      )
    }
    if (entry.kind === 'tasks') {
      const singleGroup = taskGroupCount === 1
      const visibleTasks = taskDebug
        ? entry.tasks
        : entry.tasks.filter((task) =>
            (task.attachments ?? []).some(
              (attachment) =>
                attachment.kind === 'file' ||
                attachment.kind === 'html' ||
                attachment.kind === 'image' ||
                attachment.kind === 'schedule' ||
                attachment.kind === 'credential_request',
            ),
          )
      if (visibleTasks.length === 0) return null
      return (
        <li
          key={entry.key}
          data-timeline-key={entry.key}
          className="sb-message sb-message-task"
          data-role="task"
          data-task-group={visibleTasks.map((task) => task.id).join(',')}
        >
          <section
            className="sb-inline-group sb-inline-tasks"
            data-testid={
              singleGroup ? 'superbot-inline-tasks' : `superbot-inline-tasks-${visibleTasks[0]?.id ?? 'group'}`
            }
            aria-label={t('superbot.tasks.title')}
          >
            <h2 className="sb-sr-only">{t('superbot.tasks.title')}</h2>
            <div className="sb-task-list">
              {visibleTasks.map((task) => (
                <TaskCard
                  key={task.id}
                  task={task}
                  pending={pending}
                  onCommand={sendCommand}
                  t={t}
                  language={language}
                  loadImage={loadAttachmentImage}
                  credentialSaved={credentialSaved}
                  onOpenHtml={(attachment) => void openAttachmentHtml(attachment)}
                  onOpenImage={(attachment) => setImagePreview(attachment)}
                  onOpenFile={(attachment) => void runAttachmentPathCommand('path_open', attachment)}
                  onRevealFile={(attachment) =>
                    void runAttachmentPathCommand('path_reveal', attachment)
                  }
                  onDownloadFile={(attachment) => void downloadAttachment(attachment)}
                  onOpenCredential={openCredentialRequest}
                  scheduleInline={scheduleInline}
                  debug={taskDebug}
                />
              ))}
            </div>
          </section>
        </li>
      )
    }
    if (entry.kind === 'synthetic') {
      return (
        <li
          key={entry.key}
          data-timeline-key={entry.key}
          className="sb-message sb-message-assistant has-attachments sb-message-approval-only"
          data-role="assistant"
          data-timeline-kind="synthetic"
          data-testid={
            entry.approvals.length > 0
              ? syntheticApprovalCount === 1
                ? 'superbot-approval-message'
                : `superbot-approval-message:${entry.key}`
              : syntheticPendingCount === 1
                ? 'superbot-pending-message'
                : `superbot-pending-message:${entry.key}`
          }
        >
          <div className="sb-bubble-wrap">
            <span className="sb-sr-only sb-role">{t(ROLE_KEYS.assistant)}</span>
            <div className="sb-bubble sb-bubble-assistant has-attachments">
              <p className="sb-message-text selectable">
                {t(
                  entry.approvals.length > 0
                    ? 'superbot.approval.bubbleLead'
                    : 'superbot.pending.bubbleLead',
                )}
              </p>
              <BubbleAttachments
                entries={entry.approvals}
                pendings={entry.pendings}
                now={now}
                pending={pending}
                onDecide={(approval, decision) =>
                  void decideApproval(SYNTHETIC_APPROVAL_ATTACH, approval, decision)
                }
                onChoose={(item, optionIndex) => void choosePending(item, optionIndex)}
                t={t}
                language={language}
              />
            </div>
          </div>
        </li>
      )
    }
    if (entry.kind === 'collab') {
      const event = entry.event
      return (
        <li
          key={entry.key}
          data-timeline-key={entry.key}
          className="sb-message sb-message-collab"
          data-role="collab"
          data-collab-seq={event.seq}
          data-testid={`superbot-collab-event-${event.seq}`}
        >
          <div className="sb-bubble-wrap">
            <span className="sb-sr-only sb-role">{t('superbot.collab.title')}</span>
            <div className="sb-bubble sb-bubble-collab">
              <CollabEventCard event={event} language={language} t={t} />
            </div>
          </div>
        </li>
      )
    }
    const message = entry.message
    const clock = formatClock(message.at, language)
    const timestamp = (
      <time className="sb-sr-only" dateTime={new Date(message.at).toISOString()}>
        {clock}
      </time>
    )
    if (message.role === 'user') {
      const userAttachments = message.attachments ?? []
      return (
        <li
          key={entry.key}
          data-timeline-key={entry.key}
          className="sb-message sb-message-user"
          data-role="user"
          data-testid={`superbot-message-${message.id}`}
        >
          <div className="sb-bubble-wrap">
            <span className="sb-sr-only sb-role">{t(ROLE_KEYS.user)}</span>
            {timestamp}
            <div
              className={`sb-bubble sb-bubble-user${userAttachments.length > 0 ? ' has-attachments' : ''}`}
              {...messageContextMenuProps(message)}
            >
              {message.text || userAttachments.length === 0 ? (
                <p className="sb-message-text selectable">{message.text}</p>
              ) : null}
              {userAttachments.length > 0 ? (
                <div
                  className="sb-user-attachments"
                  data-testid={`superbot-user-attachments-${message.id}`}
                  aria-label={t('superbot.composer.attachmentsLabel')}
                >
                  {userAttachments.map((attachment, index) => (
                    <span
                      key={`${attachment.path}:${index}`}
                      className="sb-user-attachment"
                      data-testid={`superbot-user-attachment-${message.id}-${index}`}
                      data-kind={attachment.kind}
                    >
                      <Icon name={attachment.kind === 'dir' ? 'folder' : 'file'} size={12} />
                      <b>{attachment.label ?? attachment.name}</b>
                      {attachment.label ? <small>{attachment.name}</small> : null}
                    </span>
                  ))}
                </div>
              ) : null}
            </div>
            {renderMessageMore(message)}
          </div>
        </li>
      )
    }
    if (message.role === 'assistant') {
      const entries = entry.approvals
      const pendings = entry.pendings
      const attachApprovals = entries.length > 0 || pendings.length > 0
      return (
        <li
          key={entry.key}
          data-timeline-key={entry.key}
          className={`sb-message sb-message-assistant${attachApprovals ? ' has-attachments' : ''}`}
          data-role="assistant"
          data-testid={`superbot-message-${message.id}`}
        >
          <div className="sb-bubble-wrap">
            <span className="sb-sr-only sb-role">{t(ROLE_KEYS.assistant)}</span>
            {timestamp}
            <div
              className={`sb-bubble sb-bubble-assistant${attachApprovals ? ' has-attachments' : ''}`}
              {...messageContextMenuProps(message)}
            >
              <p className="sb-message-text selectable">{message.text}</p>
              {attachApprovals ? (
                <BubbleAttachments
                  entries={entries}
                  pendings={pendings}
                  now={now}
                  pending={pending}
                  onDecide={(approval, decision) =>
                    void decideApproval(message.id, approval, decision)
                  }
                  onChoose={(item, optionIndex) => void choosePending(item, optionIndex)}
                  t={t}
                  language={language}
                />
              ) : null}
            </div>
            {renderMessageReactions(message)}
            {renderMessageMore(message)}
          </div>
        </li>
      )
    }
    if (message.role === 'followup') {
      return (
        <li
          key={entry.key}
          data-timeline-key={entry.key}
          className="sb-message sb-message-followup"
          data-role="followup"
          data-testid={`superbot-message-${message.id}`}
        >
          <div className="sb-bubble-wrap">
            {timestamp}
            <div className="sb-bubble sb-bubble-followup" {...messageContextMenuProps(message)}>
              <span className="sb-followup-badge">
                <Icon name="zap" size={12} />
                <span className="sb-role">{t(ROLE_KEYS.followup)}</span>
              </span>
              <p className="sb-message-text selectable">{message.text}</p>
            </div>
            {renderMessageReactions(message)}
            {renderMessageMore(message)}
          </div>
        </li>
      )
    }
    return (
      <li
        key={entry.key}
        data-timeline-key={entry.key}
        className="sb-message sb-message-system"
        data-role="system"
        data-testid={`superbot-message-${message.id}`}
      >
        <div className="sb-system-chip">
          <span className="sb-sr-only sb-role">{t(ROLE_KEYS.system)}</span>
          <p className="sb-system-text selectable">{message.text}</p>
          {timestamp}
        </div>
      </li>
    )
  }

  return (
    <section
      id="route-page"
      className="sb-page"
      data-testid="superbot-page"
      data-state={pageState}
      data-enabled={snapshot ? (snapshot.enabled ? 'true' : 'false') : 'unknown'}
      onDragEnter={onPageDragEnter}
      onDragOver={onPageDragOver}
      onDragLeave={onPageDragLeave}
      onDrop={onPageDrop}
    >
      <span className="sb-sr-only" id="route-marker" data-testid="page-marker">
        {SUPERBOT_ROUTE.marker}
      </span>
      <header
        className="sb-topbar"
        data-testid="superbot-topbar"
        data-tauri-drag-region="deep"
      >
        <h1 className="sb-topbar-title">{t('page.superbot.title')}</h1>
        {snapshot ? (
          <div className="sb-topbar-actions">
            <button
              ref={sidebarToggleRef}
              type="button"
              className="sb-btn sb-btn-sm sb-btn-ghost"
              data-testid="superbot-sidebar-toggle"
              aria-controls="sb-sidebar"
              aria-expanded={showSidebar}
              aria-label={t(sidebarOpen ? 'superbot.side.collapse' : 'superbot.side.expand')}
              title={t(sidebarOpen ? 'superbot.side.collapse' : 'superbot.side.expand')}
              disabled={showBrowserPane}
              onClick={() => setSidebarOpen((open) => !open)}
            >
              <Icon name="panel" size={13} />
              <span className="sb-sidebar-toggle-label">
                {t(sidebarOpen ? 'superbot.side.collapse' : 'superbot.side.expand')}
              </span>
            </button>
          </div>
        ) : null}
      </header>

      {snapshot === null ? (
        <div className="sb-state">
          {readFailure ? (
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
          {loading && readFailure === null ? (
            <div className="sb-loading" role="status" data-testid="superbot-loading">
              {t('superbot.loading')}
            </div>
          ) : null}
        </div>
      ) : (
        <div
          className={layoutClass}
          style={layoutStyle}
          data-testid="superbot-layout"
          data-sidebar={showSidebar ? 'open' : 'collapsed'}
        >
          <div className="sb-chat-col">
            {staleAlert || actionAlert || notice ? (
              <div className="sb-notices">
                {staleAlert}
                {actionAlert}
                {notice ? (
                  <div className="sb-alert sb-alert-info" role="status" data-testid="superbot-notice">
                    <span>{notice}</span>
                  </div>
                ) : null}
              </div>
            ) : null}
            <div
              className="sb-stream"
              role="region"
              aria-label={t('superbot.timeline.title')}
              data-testid="superbot-timeline"
              ref={streamRef}
              onScroll={onStreamScroll}
              onWheel={onStreamWheel}
              onTouchStart={onStreamTouchStart}
              onTouchMove={onStreamTouchMove}
              onPointerDown={onStreamPointerDown}
            >
              <div className="sb-stream-inner" ref={streamInnerRef}>
                {!snapshot.enabled ? (
                  <div className="sb-welcome" data-testid="superbot-welcome" data-mode="disabled">
                    <div className="sb-welcome-card sb-welcome-disabled" role="status" data-testid="superbot-disabled">
                      <span className="sb-welcome-icon" aria-hidden="true">
                        <Icon name="sparkle" size={22} />
                      </span>
                      <h2>{t('superbot.disabled.title')}</h2>
                      <p>{t('superbot.disabled.body')}</p>
                      <button
                        type="button"
                        className="sb-btn sb-btn-primary"
                        data-testid="superbot-enable-cta"
                        disabled={Boolean(pending['enable'])}
                        onClick={toggleEnabled}
                      >
                        {t('superbot.enableCta')}
                      </button>
                    </div>
                  </div>
                ) : null}

                {showEmptyWelcome ? (
                  <div className="sb-welcome" data-testid="superbot-welcome" data-mode="empty">
                    <div className="sb-welcome-card" data-testid="superbot-timeline-empty">
                      <span className="sb-welcome-icon" aria-hidden="true">
                        <Icon name="message" size={22} />
                      </span>
                      <h2>{t('superbot.welcome.title')}</h2>
                      <p>{t('superbot.welcome.body')}</p>
                      <div className="sb-starters">
                        {STARTER_KEYS.map((key) => (
                          <button
                            key={key}
                            type="button"
                            className="sb-starter"
                            onClick={() => pickStarter(key)}
                          >
                            {t(key)}
                          </button>
                        ))}
                      </div>
                    </div>
                  </div>
                ) : null}

                {timeline.length > 0 ? (
                  <ol className="sb-messages" data-testid="superbot-messages">
                    {timeline.map((entry) => renderTimelineEntry(entry))}
                  </ol>
                ) : null}

                {visibleStreamingReply ? (
                  <div
                    key={visibleStreamingReply.streamId}
                    className="sb-message sb-message-assistant sb-message-streaming"
                    data-role="assistant"
                    data-testid="superbot-streaming-reply"
                    data-stream-id={visibleStreamingReply.streamId}
                  >
                    <div className="sb-bubble-wrap">
                      <span className="sb-sr-only sb-role">{t('superbot.role.assistant')}</span>
                      <div
                        className="sb-bubble sb-bubble-assistant sb-streaming-bubble"
                        aria-live="polite"
                        aria-label={t('superbot.streaming.label')}
                        aria-busy="true"
                      >
                        <p className="sb-message-text selectable">
                          {visibleStreamingReply.text}
                          <span className="sb-streaming-cursor" aria-hidden="true" />
                        </p>
                      </div>
                    </div>
                  </div>
                ) : null}

                {showThinking && thinkingFrame ? (
                  <div
                    key={thinkingFrame.key}
                    className={`sb-message sb-message-assistant sb-message-thinking is-${thinkingFrame.phase}`}
                    data-role="assistant"
                    data-testid="superbot-thinking-placeholder"
                    data-processing-key={thinkingFrame.key}
                    data-phase={thinkingFrame.phase}
                  >
                    <div className="sb-bubble-wrap">
                      <span className="sb-sr-only sb-role">{t('superbot.role.assistant')}</span>
                      <div
                        className="sb-bubble sb-bubble-assistant sb-thinking-bubble"
                        role="status"
                      >
                        <span className="sb-thinking-emoji" aria-hidden="true">
                          <span key={busyEmoji} className="sb-thinking-emoji-glyph">
                            {busyEmoji}
                          </span>
                        </span>
                        <span className="sb-thinking-dots" aria-hidden="true">
                          <span className="sb-thinking-dot" aria-hidden="true" />
                          <span className="sb-thinking-dot" aria-hidden="true" />
                          <span className="sb-thinking-dot" aria-hidden="true" />
                        </span>
                        <span className="sb-sr-only">{t('superbot.thinking')}</span>
                      </div>
                    </div>
                  </div>
                ) : null}
              </div>
            </div>

            <div className="sb-composer-wrap">
              {showJump ? (
                <button
                  type="button"
                  className="sb-jump-latest"
                  data-testid="superbot-jump-latest"
                  onClick={jumpToLatest}
                >
                  <Icon name="chevDown" size={13} />
                  <span>{t('superbot.jump.latest')}</span>
                </button>
              ) : null}
              {replyTarget ? (
                <div className="sb-reply-preview" data-testid="superbot-reply-preview">
                  <div className="sb-reply-preview-body">
                    <span className="sb-reply-preview-role">
                      {t('superbot.reply.preview', { role: t(ROLE_KEYS[replyTarget.role]) })}
                    </span>
                    <span className="sb-reply-preview-snippet">{replyTarget.snippet}</span>
                  </div>
                  <button
                    type="button"
                    className="sb-reply-cancel"
                    data-testid="superbot-reply-cancel"
                    aria-label={t('superbot.reply.cancel')}
                    title={t('superbot.reply.cancel')}
                    onClick={() => {
                      setReplyTarget(null)
                      textareaRef.current?.focus()
                    }}
                  >
                    <Icon name="x" size={13} />
                  </button>
                </div>
              ) : null}
              <form
                className={`sb-composer${snapshot.busy ? ' is-working' : ''}`}
                data-testid="superbot-composer-form"
                onSubmit={submitComposer}
              >
                {attachments.length > 0 ? (
                  <div
                    className="sb-composer-attachments"
                    data-testid="superbot-composer-attachments"
                    aria-live="polite"
                    aria-label={t('superbot.composer.attachmentsLabel')}
                  >
                    {attachments.map((attachment, index) => (
                      <span
                        key={attachment.id}
                        className="sb-attach-chip"
                        data-testid={`superbot-composer-attachment-${index}`}
                        data-kind={attachment.kind}
                        data-image={attachment.image ? 'true' : 'false'}
                      >
                        <Icon name={attachment.kind === 'dir' ? 'folder' : 'file'} size={12} />
                        <b>{attachment.label}</b>
                        <small>{attachment.name}</small>
                        <button
                          type="button"
                          data-testid={`superbot-composer-attachment-remove-${index}`}
                          aria-label={t('chat.composer.remove', { name: attachment.name })}
                          onClick={() => removeAttachment(attachment.id)}
                        >
                          <Icon name="x" size={11} />
                        </button>
                      </span>
                    ))}
                  </div>
                ) : null}
                <div className="sb-composer-field">
                  <div className="sb-composer-sizer" aria-hidden="true" ref={sizerRef}>
                    {composer || ' '}
                  </div>
                  <label className="sb-sr-only" htmlFor="sb-composer">
                    {t('superbot.composer.label')}
                  </label>
                  <textarea
                    ref={textareaRef}
                    id="sb-composer"
                    className="sb-composer-input selectable"
                    data-testid="superbot-composer"
                    rows={2}
                    value={composer}
                    onChange={(event) => updateComposer(event.target.value)}
                    onPaste={onComposerPaste}
                    onCompositionStart={onComposerCompositionStart}
                    onCompositionEnd={onComposerCompositionEnd}
                    onKeyDown={onComposerKeyDown}
                  />
                </div>
                {attachmentOpen ? (
                  <div
                    ref={attachmentDrawerRef}
                    className="sb-attachment-drawer"
                    role="menu"
                    aria-label={t('chat.composer.addContext')}
                    data-testid="superbot-attachment-drawer"
                  >
                    <div className="sb-pick-head">
                      <Icon name="plus" size={13} />
                      <b>{t('chat.composer.addContext')}</b>
                    </div>
                    <div className="sb-attachment-group">
                      <div className="sb-pick-group-label">{t('chat.composer.attachLocal')}</div>
                      <button
                        type="button"
                        role="menuitem"
                        data-testid="superbot-add-file"
                        disabled={!snapshot.enabled || attachments.length >= MAX_COMPOSER_ATTACHMENTS}
                        title={t('chat.composer.chooseFilesDesc')}
                        onClick={() => void addFilesFromPicker()}
                      >
                        <span className="sb-pick-icon is-file">
                          <Icon name="file" size={14} />
                        </span>
                        <span>
                          <b>{t('chat.composer.chooseFiles')}</b>
                          <small>{t('chat.composer.chooseFilesDesc')}</small>
                        </span>
                      </button>
                      <button
                        type="button"
                        role="menuitem"
                        data-testid="superbot-add-dir"
                        disabled={!snapshot.enabled || attachments.length >= MAX_COMPOSER_ATTACHMENTS}
                        title={t('chat.composer.chooseDirDesc')}
                        onClick={() => void addDirFromPicker()}
                      >
                        <span className="sb-pick-icon is-dir">
                          <Icon name="folder" size={14} />
                        </span>
                        <span>
                          <b>{t('chat.composer.chooseDir')}</b>
                          <small>{t('chat.composer.chooseDirDesc')}</small>
                        </span>
                      </button>
                    </div>
                  </div>
                ) : null}
                <div className="sb-composer-bar">
                  <div className="sb-composer-actions">
                    <button
                      ref={composerPlusRef}
                      type="button"
                      className="sb-composer-plus"
                      data-testid="superbot-composer-plus"
                      aria-label={t('superbot.composer.addAttachment')}
                      title={
                        attachments.length >= MAX_COMPOSER_ATTACHMENTS
                          ? t('superbot.composer.limit')
                          : t('superbot.composer.addAttachment')
                      }
                      aria-haspopup="menu"
                      aria-expanded={attachmentOpen}
                      disabled={!snapshot.enabled || attachments.length >= MAX_COMPOSER_ATTACHMENTS}
                      onClick={() => setAttachmentOpen((open) => !open)}
                    >
                      <Icon name="plus" size={14} />
                    </button>
                    {!snapshot.enabled ? (
                      <div className="sb-composer-hints">
                        <span className="sb-hint" data-testid="superbot-send-hint">
                          {t('superbot.send.disabledHint')}
                        </span>
                      </div>
                    ) : null}
                  </div>
                  <button
                    type={stopMode ? 'button' : 'submit'}
                    className="sb-send-btn"
                    data-testid="superbot-send"
                    data-mode={stopMode ? 'stop' : 'send'}
                    aria-label={t(stopMode ? 'superbot.stop' : 'superbot.send')}
                    title={t(stopMode ? 'superbot.stop' : 'superbot.send')}
                    disabled={
                      stopMode
                        ? Boolean(pending['stop'])
                        : !snapshot.enabled || !composerHasDraft || Boolean(pending['send'])
                    }
                    onClick={
                      stopMode ? () => void sendCommand('stop', { type: 'stop' }) : undefined
                    }
                  >
                    <Icon name={stopMode ? 'pause' : 'send'} size={14} />
                  </button>
                </div>
              </form>
            </div>
          </div>

          {showBrowserPane ? null : showSidebar ? (
            <SuperbotSidebar
              snapshot={snapshot}
              tab={sidebarTab}
              revision={sidebarRevision}
              onCommand={runSidebarCommand}
              onTabChange={setSidebarTab}
              onCollapse={collapseSidebar}
              anvi={anvi}
              onAnviRefresh={anviRefresh}
              onOpenBrowser={openBrowserPane}
              resizer={railResizer}
            />
          ) : null}

          {showBrowserPane ? (
            <aside
              className="sb-browser-panel"
              data-testid="superbot-browser-pane"
              aria-label={t('superbot.browser.title')}
            >
              {railResizer}
              {browserTaskRunning ? null : (
                <button
                  type="button"
                  className="sb-browser-close"
                  data-testid="superbot-browser-close"
                  aria-label={t('superbot.browser.close')}
                  title={t('superbot.browser.close')}
                  onClick={() => setBrowserPaneOpen(false)}
                >
                  <Icon name="panel" size={14} />
                </button>
              )}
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
      )}
      {dropOverlay && snapshot?.enabled ? (
        <div className="sb-drop-overlay" data-testid="superbot-drop-overlay" aria-hidden="true">
          <div className="sb-drop-card">
            <Icon name="upload" size={16} />
            <span>{t('superbot.composer.dropHint')}</span>
          </div>
        </div>
      ) : null}
      {imagePreview ? (
        <div
          className="sb-attach-modal-backdrop"
          role="presentation"
          onClick={() => setImagePreview(null)}
        >
          <div
            className="sb-attach-modal"
            role="dialog"
            aria-modal="true"
            aria-label={imagePreview.name}
            data-testid="superbot-image-preview"
            onClick={(event) => event.stopPropagation()}
          >
            <header className="sb-attach-modal-head">
              <div>
                <h3>{imagePreview.name}</h3>
                <p className="sb-attach-modal-meta">
                  <span className="sb-attach-tag">{imagePreview.typeLabel}</span>
                  {imagePreview.bytes !== undefined ? (
                    <span>{formatAttachmentBytes(imagePreview.bytes)}</span>
                  ) : null}
                  {imagePreview.relative ? <span>{imagePreview.relative}</span> : null}
                </p>
              </div>
              <button
                type="button"
                className="sb-iconbtn"
                data-testid="superbot-image-preview-close"
                aria-label={t('superbot.attachment.image.close')}
                onClick={() => setImagePreview(null)}
              >
                <Icon name="x" size={14} />
              </button>
            </header>
            <div className="sb-attach-modal-body">
              {imagePreviewSrc ? (
                <img src={imagePreviewSrc} alt={imagePreview.name} />
              ) : imagePreviewError ? (
                <p className="sb-attach-modal-error" role="alert">
                  {t('superbot.attachment.image.error')}
                </p>
              ) : (
                <p className="sb-attach-modal-loading" role="status">
                  {t('superbot.attachment.image.loading')}
                </p>
              )}
            </div>
          </div>
        </div>
      ) : null}
      {credentialOpen ? (
        <CredentialModal
          key={credentialOpen.requestId}
          attachment={credentialOpen}
          onCancel={() => setCredentialOpen(null)}
          onSaved={onCredentialSaved}
        />
      ) : null}
      {messageMenu ? (
        <MessageMenu
          key={`${messageMenu.messageId}:${messageMenu.x}:${messageMenu.y}`}
          target={messageMenu}
          reactionEmojis={reactions[messageMenu.messageId] ?? []}
          onClose={closeMessageMenu}
          onNotice={showNotice}
          onReply={beginReply}
          onDownload={(attachment) => void downloadAttachment(attachment)}
          onToggleReaction={toggleReaction}
        />
      ) : null}
    </section>
  )
}
