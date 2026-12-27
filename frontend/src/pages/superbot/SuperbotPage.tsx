// The independent Super Bot timeline, laid out as a chat-first page.
//
// One page, one persistent conversation: a compact identity bar, one centred
// scrollable stream whose bubbles and inline work cards carry the whole story,
// and a composer anchored to the bottom. The host owns state and
// authorizations; this page only reads snapshots, sends explicit commands,
// shows read/command failures and hands browser control back when the page is
// hidden, blurred or unmounted. It never polls while disabled and never
// collects keystroke contents.

import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type FormEvent,
  type KeyboardEvent as ReactKeyboardEvent,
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
import { useSendShortcut } from '../../preferences/flags'
import { SUPERBOT_ROUTE } from '../../shell/routes'
import {
  describeSuperbotError,
  loadSuperbotSnapshot,
  sendSuperbotCommand,
  subscribeSuperbotChanged,
  type SuperbotCommand,
  type SuperbotCredentialAttachment,
  type SuperbotCredentialResult,
  type SuperbotFileAttachment,
  type SuperbotScheduleAttachment,
  type SuperbotSnapshot,
  type SuperbotTask,
} from './client'
import { readImagePreview } from '../../workspace/client'
import {
  BUSY_DOTS_FRAMES,
  BUSY_DOTS_INTERVAL_MS,
  BUSY_DOTS_REDUCED,
  BUSY_OPERATION_EMOJI,
  busyDotsFrame,
  busyOperationEmoji,
  isLiveTask,
  prefersReducedMotion,
} from './busyOperation'
import CredentialCard from './CredentialCard'
import CredentialModal from './CredentialModal'
import ScheduleAttachmentCard from './ScheduleAttachmentCard'
import {
  useScheduleInlineController,
  type ScheduleInlineController,
} from './scheduleInline'
import SuperbotSidebar, { type SidebarCommand, type SidebarTab } from './SuperbotSidebar'
import {
  buildSuperbotTimeline,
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

type AttachmentSegment =
  | { key: string; type: 'schedule'; index: number; attachment: SuperbotScheduleAttachment }
  | { key: string; type: 'html'; index: number; attachment: SuperbotFileAttachment }
  | { key: string; type: 'images'; index: number; attachments: SuperbotFileAttachment[] }
  | { key: string; type: 'file'; index: number; attachment: SuperbotFileAttachment }
  | { key: string; type: 'credential'; index: number; attachment: SuperbotCredentialAttachment }

type SavedCredentialState = Record<string, { savedAt: number; savedFields: string[] }>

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
                    <AttachmentImageThumb
                      key={`${attachment.path}-${originalIndex}`}
                      taskId={taskId}
                      attachment={attachment}
                      index={originalIndex}
                      loadImage={loadImage}
                      onOpenImage={onOpenImage}
                      t={t}
                    />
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
  onOpenCredential,
  scheduleInline,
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
  onOpenCredential: (attachment: SuperbotCredentialAttachment) => void
  scheduleInline: ScheduleInlineController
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
      data-kind={task.kind}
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
        onOpenCredential={onOpenCredential}
        scheduleInline={scheduleInline}
        t={t}
      />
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
// decision cards live here so a decision always reads as part of the Super Bot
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
  const [snapshot, setSnapshot] = useState<SuperbotSnapshot | null>(null)
  const [loading, setLoading] = useState(true)
  const [readFailure, setReadFailure] = useState<ReadFailure | null>(null)
  const [actionFailure, setActionFailure] = useState<string | null>(null)
  const [pending, setPending] = useState<Record<string, boolean>>({})
  const [composer, setComposer] = useState('')
  const [idleDraft, setIdleDraft] = useState('')
  const [idleError, setIdleError] = useState(false)
  const [now, setNow] = useState(() => Date.now())
  const [settingsOpen, setSettingsOpen] = useState(false)
  const [showJump, setShowJump] = useState(false)
  const [localChoices, setLocalChoices] = useState<Record<string, LocalChoice>>({})
  const [localPendingChoices, setLocalPendingChoices] = useState<Record<string, LocalPendingChoice>>({})
  const [sidebarTab, setSidebarTab] = useState<SidebarTab>('schedules')
  const [sidebarOpen, setSidebarOpen] = useState(true)
  const [sidebarRevision, setSidebarRevision] = useState(0)
  const [browserPaneOpen, setBrowserPaneOpen] = useState(false)
  const [imagePreview, setImagePreview] = useState<SuperbotFileAttachment | null>(null)
  const [imagePreviewSrc, setImagePreviewSrc] = useState<string | null>(null)
  const [imagePreviewError, setImagePreviewError] = useState<string | null>(null)
  const [credentialOpen, setCredentialOpen] = useState<SuperbotCredentialAttachment | null>(null)
  const [credentialSaved, setCredentialSaved] = useState<SavedCredentialState>({})
  const imageCacheRef = useRef(new Map<string, Promise<string>>())
  const [browserTabs, setBrowserTabs] = useState<BrowserTabInfo[]>([])
  const [browserActiveId, setBrowserActiveId] = useState<string | null>(null)
  const [browserUrl, setBrowserUrl] = useState('')
  const browserTabsRef = useRef<BrowserTabInfo[]>([])
  const browserActiveIdRef = useRef<string | null>(null)
  const localTabSeqRef = useRef(0)
  browserTabsRef.current = browserTabs
  browserActiveIdRef.current = browserActiveId

  const bumpScheduleSidebar = useCallback(() => {
    setSidebarRevision((value) => value + 1)
  }, [])
  const scheduleInline = useScheduleInlineController(bumpScheduleSidebar)

  const textareaRef = useRef<HTMLTextAreaElement>(null)
  // IME composition state: Enter inside a composition confirms candidate text
  // and must never send or clear the draft.
  const composingRef = useRef(false)
  const sizerRef = useRef<HTMLDivElement>(null)
  const streamRef = useRef<HTMLDivElement>(null)
  const stickToBottomRef = useRef(true)
  const settingsAnchorRef = useRef<HTMLDivElement>(null)
  const settingsButtonRef = useRef<HTMLButtonElement>(null)
  const sidebarToggleRef = useRef<HTMLButtonElement>(null)

  useAutoGrow(textareaRef, sizerRef, composer)

  const mountedRef = useRef(true)
  const seqRef = useRef(0)
  const appliedSeqRef = useRef(0)
  const hasSnapshotRef = useRef(false)
  const pendingRef = useRef<Set<string>>(new Set())
  const localChoicesRef = useRef<Record<string, LocalChoice>>({})
  const localPendingChoicesRef = useRef<Record<string, LocalPendingChoice>>({})
  const lastCommandErrorRef = useRef<string | null>(null)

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

  // Settings are a local popover: opening or closing it never reads or writes
  // host state. Outside clicks and Escape dismiss it, and Escape only returns
  // focus to the trigger when focus was inside settings, so a draft in the
  // composer keeps its focus otherwise.
  useEffect(() => {
    if (!settingsOpen) return
    const onPointerDown = (event: Event) => {
      const anchor = settingsAnchorRef.current
      if (anchor && event.target instanceof Node && anchor.contains(event.target)) return
      setSettingsOpen(false)
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return
      const anchor = settingsAnchorRef.current
      const active = document.activeElement
      if (anchor && active instanceof Node && anchor.contains(active)) {
        event.preventDefault()
        event.stopPropagation()
        settingsButtonRef.current?.focus()
      }
      setSettingsOpen(false)
    }
    document.addEventListener('pointerdown', onPointerDown)
    document.addEventListener('keydown', onKeyDown)
    return () => {
      document.removeEventListener('pointerdown', onPointerDown)
      document.removeEventListener('keydown', onKeyDown)
    }
  }, [settingsOpen])

  // The conversation follows new work while the reader stays near the tail;
  // scrolling up into history leaves the position alone. A disabled page
  // always starts at its welcome explanation, even when old records remain.
  const streamContentKey = snapshot
    ? `${snapshot.enabled ? 'on' : 'off'}:${snapshot.messages.length}:${snapshot.tasks.length}:${snapshot.approvals.length}:${snapshot.pending.length}:${snapshot.pendingHistory.length}`
    : ''
  const lastEnabledRef = useRef<boolean | null>(null)
  useEffect(() => {
    const stream = streamRef.current
    if (!stream || !snapshot) return
    if (!snapshot.enabled) {
      stream.scrollTop = 0
      lastEnabledRef.current = false
      setShowJump(false)
      return
    }
    if (lastEnabledRef.current !== true) {
      stickToBottomRef.current = true
      lastEnabledRef.current = true
    }
    if (stickToBottomRef.current) {
      stream.scrollTop = stream.scrollHeight
      setShowJump(false)
    }
  }, [streamContentKey])

  const onStreamScroll = () => {
    const stream = streamRef.current
    if (!stream) return
    const distance = stream.scrollHeight - stream.scrollTop - stream.clientHeight
    stickToBottomRef.current = distance <= 80
    setShowJump(distance > 160 && stream.scrollHeight > stream.clientHeight + 80)
  }

  const jumpToLatest = () => {
    const stream = streamRef.current
    if (!stream) return
    stream.scrollTop = stream.scrollHeight
    stickToBottomRef.current = true
    setShowJump(false)
  }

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
    // A submit while an IME composition is active is never a send.
    if (composingRef.current || !snapshot?.enabled || !composer.trim()) return
    const ok = await sendCommand('send', { type: 'send', text: composer })
    if (ok && mountedRef.current) setComposer('')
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
    setComposer(t(key))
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

  const collapseSidebar = () => {
    setSidebarOpen(false)
    sidebarToggleRef.current?.focus()
  }

  const liveTasks = snapshot ? snapshot.tasks.filter(isLiveTask) : []
  const hasLiveTasks = liveTasks.length > 0

  const presenceStatus = !snapshot
    ? 'disabled'
    : !snapshot.enabled
      ? 'disabled'
      : snapshot.busy
        ? 'busy'
        : 'ready'
  const presenceKey: MessageKey =
    presenceStatus === 'busy'
      ? 'superbot.status.busy'
      : presenceStatus === 'ready'
        ? 'superbot.status.ready'
        : 'superbot.status.disabled'

  const showEmptyWelcome =
    snapshot?.enabled === true &&
    snapshot.messages.length === 0 &&
    snapshot.tasks.length === 0 &&
    snapshot.approvals.length === 0 &&
    snapshot.pending.length === 0 &&
    snapshot.pendingHistory.length === 0 &&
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
  const [busyDotsIndex, setBusyDotsIndex] = useState(0)
  const busyReducedMotion = showThinking && prefersReducedMotion()

  useEffect(() => {
    setBusyDotsIndex(0)
    if (!showThinking || busyReducedMotion) return
    const timer = window.setInterval(() => {
      setBusyDotsIndex((index) => (index + 1) % BUSY_DOTS_FRAMES.length)
    }, BUSY_DOTS_INTERVAL_MS)
    return () => window.clearInterval(timer)
  }, [showThinking, busyReducedMotion])

  const busyEmoji =
    showThinking && snapshot !== null
      ? busyOperationEmoji(snapshot)
      : BUSY_OPERATION_EMOJI.thinking
  const busyDots = busyReducedMotion ? BUSY_DOTS_REDUCED : busyDotsFrame(busyDotsIndex)

  // One unified chronological timeline built from host timestamps and anchors:
  // cards stay at their original assistant reply even after later user or
  // assistant messages arrive, tasks interleave inline and echoes sit at their
  // real decision/message time.
  const timeline = useMemo(
    () => (snapshot ? buildSuperbotTimeline(snapshot, localChoices, localPendingChoices) : []),
    [snapshot, localChoices, localPendingChoices],
  )
  const taskGroupCount = timeline.filter((entry) => entry.kind === 'tasks').length
  const syntheticApprovalCount = timeline.filter(
    (entry) => entry.kind === 'synthetic' && entry.approvals.length > 0,
  ).length
  const syntheticPendingCount = timeline.filter(
    (entry) => entry.kind === 'synthetic' && entry.approvals.length === 0,
  ).length

  // Context status is host-reported only: tokens are an estimate and the
  // window is shown only when the catalog model really provides one.
  const contextState = snapshot?.context ?? null
  const contextCompactedMessages = contextState?.summary?.coveredMessages ?? 0
  const compactDisabled =
    snapshot === null ||
    contextState === null ||
    !snapshot.enabled ||
    snapshot.busy ||
    contextState.compacting ||
    contextState.uncompactedMessages <= 0 ||
    contextState.uncompactedMessages <= contextState.keepRecentMessages

  const compactContext = () => {
    if (compactDisabled || pendingRef.current.has('compact')) return
    void sendCommand('compact', { type: 'compact' })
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
      return (
        <li
          key={entry.key}
          data-timeline-key={entry.key}
          className="sb-message sb-message-task"
          data-role="task"
          data-task-group={entry.tasks.map((task) => task.id).join(',')}
        >
          <section
            className="sb-inline-group sb-inline-tasks"
            data-testid={
              singleGroup ? 'superbot-inline-tasks' : `superbot-inline-tasks-${entry.tasks[0]?.id ?? 'group'}`
            }
            aria-label={t('superbot.tasks.title')}
          >
            <h2 className="sb-sr-only">{t('superbot.tasks.title')}</h2>
            <div className="sb-task-list">
              {entry.tasks.map((task) => (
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
                  onOpenCredential={openCredentialRequest}
                  scheduleInline={scheduleInline}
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
    const message = entry.message
    const clock = formatClock(message.at, language)
    const timestamp = (
      <time className="sb-sr-only" dateTime={new Date(message.at).toISOString()}>
        {clock}
      </time>
    )
    if (message.role === 'user') {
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
            <div className="sb-bubble sb-bubble-user">
              <p className="sb-message-text selectable">{message.text}</p>
            </div>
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
            <div className="sb-bubble sb-bubble-followup">
              <span className="sb-followup-badge">
                <Icon name="zap" size={12} />
                <span className="sb-role">{t(ROLE_KEYS.followup)}</span>
              </span>
              <p className="sb-message-text selectable">{message.text}</p>
            </div>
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
    >
      <span className="sb-sr-only" id="route-marker" data-testid="page-marker">
        {SUPERBOT_ROUTE.marker}
      </span>
      <header className="sb-topbar" data-testid="superbot-topbar">
        <div className="sb-topbar-id">
          <span className="sb-brand-mark" aria-hidden="true">
            <Icon name="sparkle" size={15} />
          </span>
          <div className="sb-topbar-title">
            <h1>{t('page.superbot.title')}</h1>
            {snapshot ? (
              <span
                className="sb-presence"
                data-status={presenceStatus}
                data-testid="superbot-presence"
              >
                {t(presenceKey)}
              </span>
            ) : null}
          </div>
        </div>
        {snapshot ? (
          <div className="sb-topbar-actions">
            {snapshot.busy ? (
              <span className="sb-status-pill" role="status" data-testid="superbot-busy">
                {t('superbot.busy')}
              </span>
            ) : null}
            {snapshot.enabled && hasLiveTasks ? (
              <button
                type="button"
                className="sb-btn sb-btn-sm sb-btn-danger"
                data-testid="superbot-stop-all"
                disabled={Boolean(pending['stop-all'])}
                onClick={() => void sendCommand('stop-all', { type: 'stop' })}
              >
                <Icon name="stop" size={12} />
                <span>{t('superbot.task.stopAll')}</span>
              </button>
            ) : null}
            <div className="sb-settings-wrap" ref={settingsAnchorRef}>
              <button
                ref={settingsButtonRef}
                type="button"
                className="sb-btn sb-btn-sm sb-btn-ghost"
                data-testid="superbot-settings-toggle"
                aria-haspopup="dialog"
                aria-expanded={settingsOpen}
                aria-controls="sb-settings-panel"
                onClick={() => setSettingsOpen((open) => !open)}
              >
                <Icon name="settings" size={13} />
                <span className="sb-settings-label">{t('superbot.settings.button')}</span>
              </button>
              {settingsOpen ? (
                <div
                  className="sb-settings-pop"
                  id="sb-settings-panel"
                  role="dialog"
                  aria-modal="false"
                  aria-labelledby="sb-settings-title"
                  data-testid="superbot-settings-popover"
                >
                  <header className="sb-settings-head">
                    <h2 id="sb-settings-title">{t('superbot.settings.title')}</h2>
                    <button
                      type="button"
                      className="sb-iconbtn"
                      aria-label={t('superbot.settings.close')}
                      data-testid="superbot-settings-close"
                      onClick={() => {
                        settingsButtonRef.current?.focus()
                        setSettingsOpen(false)
                      }}
                    >
                      <Icon name="x" size={14} />
                    </button>
                  </header>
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
                  <div className="sb-setting-row">
                    <div className="sb-setting-copy">
                      <span id="sb-proactive-reply-label" className="sb-setting-label">
                        {t('superbot.proactiveReply.label')}
                      </span>
                      <p id="sb-proactive-reply-hint" className="sb-hint">
                        {t('superbot.proactiveReply.hint')}
                      </p>
                    </div>
                    <button
                      id="sb-proactive-reply-switch"
                      type="button"
                      role="switch"
                      className={`sb-switch${snapshot.proactiveAutoReply ? ' is-on' : ''}`}
                      aria-checked={snapshot.proactiveAutoReply}
                      aria-labelledby="sb-proactive-reply-label"
                      aria-describedby="sb-proactive-reply-hint"
                      data-testid="superbot-proactive-reply-toggle"
                      disabled={!snapshot.enabled || !snapshot.proactive || Boolean(pending['proactiveAutoReply'])}
                      onClick={() => {
                        if (pendingRef.current.has('proactiveAutoReply')) return
                        void sendCommand('proactiveAutoReply', {
                          type: 'configure',
                          proactiveAutoReply: !snapshot.proactiveAutoReply,
                        })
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
                </div>
              ) : null}
            </div>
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
            <button
              type="button"
              className={`sb-btn sb-btn-sm${snapshot.enabled ? '' : ' sb-btn-primary'}`}
              data-testid="superbot-enable-toggle"
              disabled={Boolean(pending['enable'])}
              onClick={toggleEnabled}
            >
              {snapshot.enabled ? t('superbot.disable') : t('superbot.enable')}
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
          data-testid="superbot-layout"
          data-sidebar={showSidebar ? 'open' : 'collapsed'}
        >
          <div className="sb-chat-col">
            {staleAlert || actionAlert ? (
              <div className="sb-notices">
                {staleAlert}
                {actionAlert}
              </div>
            ) : null}
            <div
              className="sb-stream"
              role="region"
              aria-label={t('superbot.timeline.title')}
              data-testid="superbot-timeline"
              ref={streamRef}
              onScroll={onStreamScroll}
            >
              <div className="sb-stream-inner">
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

                {showThinking ? (
                  <div
                    className="sb-message sb-message-assistant sb-message-thinking"
                    data-role="assistant"
                    data-testid="superbot-thinking-placeholder"
                  >
                    <div className="sb-bubble-wrap">
                      <span className="sb-sr-only sb-role">{t('superbot.role.assistant')}</span>
                      <div
                        className="sb-bubble sb-bubble-assistant sb-thinking-bubble"
                        role="status"
                      >
                        <span className="sb-thinking-emoji" aria-hidden="true">
                          {busyEmoji}
                        </span>
                        <span className="sb-thinking-dots" aria-hidden="true">
                          {busyDots}
                        </span>
                        <span className="sb-sr-only">{t('superbot.thinking')}</span>
                      </div>
                    </div>
                  </div>
                ) : null}
              </div>
            </div>

            <div className="sb-composer-wrap">
              <div
                className="sb-context-bar"
                data-testid="superbot-context-bar"
                role="group"
                aria-label={t('superbot.context.label')}
                data-compacting={snapshot.context.compacting ? 'true' : 'false'}
              >
                <span className="sb-context-metric" data-testid="superbot-context-tokens">
                  {t('superbot.context.tokens', { tokens: snapshot.context.estimatedTokens })}
                </span>
                <span
                  className="sb-context-metric"
                  data-testid="superbot-context-window"
                  data-known={snapshot.context.windowTokens === null ? 'false' : 'true'}
                >
                  {snapshot.context.windowTokens !== null
                    ? t('superbot.context.window', { tokens: snapshot.context.windowTokens })
                    : snapshot.context.triggerChars > 0
                      ? t('superbot.context.windowUnknownBudget', {
                          chars: snapshot.context.triggerChars,
                        })
                      : t('superbot.context.windowUnknown')}
                </span>
                <span className="sb-context-metric" data-testid="superbot-context-compacted">
                  {t('superbot.context.compacted', {
                    messages: contextCompactedMessages,
                    count: snapshot.context.compactions.length,
                  })}
                </span>
                <button
                  type="button"
                  className="sb-btn sb-btn-sm"
                  data-testid="superbot-compact"
                  disabled={compactDisabled || Boolean(pending['compact'])}
                  onClick={compactContext}
                >
                  {snapshot.context.compacting
                    ? t('superbot.context.compacting')
                    : t('superbot.context.compact')}
                </button>
              </div>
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
              <form
                className={`sb-composer${snapshot.busy ? ' is-working' : ''}`}
                data-testid="superbot-composer-form"
                onSubmit={submitComposer}
              >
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
                    placeholder={snapshot.enabled ? t('superbot.composer.placeholder') : t('superbot.composer.label')}
                    onChange={(event) => setComposer(event.target.value)}
                    onCompositionStart={onComposerCompositionStart}
                    onCompositionEnd={onComposerCompositionEnd}
                    onKeyDown={onComposerKeyDown}
                  />
                </div>
                <div className="sb-composer-bar">
                  <div className="sb-composer-hints">
                    {!snapshot.enabled ? (
                      <span className="sb-hint" data-testid="superbot-send-hint">
                        {t('superbot.send.disabledHint')}
                      </span>
                    ) : (
                      <span className="sb-kbd-hint">
                        {sendShortcut === 'enter'
                          ? t('superbot.composer.shortcutEnter')
                          : t('superbot.composer.shortcutCtrl')}
                      </span>
                    )}
                  </div>
                  <button
                    type="submit"
                    className="sb-btn sb-btn-primary sb-send-btn"
                    data-testid="superbot-send"
                    aria-label={t('superbot.send')}
                    title={t('superbot.send')}
                    disabled={!snapshot.enabled || !composer.trim() || Boolean(pending['send'])}
                  >
                    <Icon name="send" size={14} />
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
            />
          ) : null}

          {showBrowserPane ? (
            <aside
              className="sb-browser-panel"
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
      )}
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
    </section>
  )
}
