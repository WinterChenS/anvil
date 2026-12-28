// Generic collaboration-event card for the Anvi timeline (ANVI-ARCH-06).
//
// The main chat stream shows host collaboration events (operator page
// reports, login negotiation, questions, approvals, task/plan changes and
// audit records) as plain, avatar-free cards that match the existing bubble
// surfaces. Everything is rendered as React text — never HTML — and the
// expandable detail shows only the bounded, redacted payload the host sent.

import type { Language, MessageKey } from '../../i18n/catalogue'
import Icon from '../../shell/Icon'
import type { AnviUiEvent } from './anviClient'

type Translate = (key: MessageKey, params?: Record<string, string | number>) => string

const KIND_KEYS: Record<string, MessageKey> = {
  browser_page_report: 'superbot.collab.kind.browser_page_report',
  browser_observation: 'superbot.collab.kind.browser_observation',
  browser_question: 'superbot.collab.kind.browser_question',
  browser_auth_required: 'superbot.collab.kind.browser_auth_required',
  browser_approval_needed: 'superbot.collab.kind.browser_approval_needed',
  browser_done: 'superbot.collab.kind.browser_done',
  browser_blocked: 'superbot.collab.kind.browser_blocked',
  browser_failed: 'superbot.collab.kind.browser_failed',
  task_status: 'superbot.collab.kind.task_status',
  plan_updated: 'superbot.collab.kind.plan_updated',
  workspace_change: 'superbot.collab.kind.workspace_change',
  approval_requested: 'superbot.collab.kind.approval_requested',
  approval_decided: 'superbot.collab.kind.approval_decided',
  audit: 'superbot.collab.kind.audit',
  tool_call: 'superbot.collab.kind.tool_call',
  tool_result: 'superbot.collab.kind.tool_result',
}

const KIND_ICONS: Record<string, string> = {
  browser_page_report: 'globe',
  browser_observation: 'globe',
  browser_question: 'help',
  browser_auth_required: 'key',
  browser_approval_needed: 'shield',
  browser_done: 'check',
  browser_blocked: 'xCircle',
  browser_failed: 'alert',
  task_status: 'clock',
  plan_updated: 'layers',
  workspace_change: 'file',
  approval_requested: 'shield',
  approval_decided: 'shield',
  audit: 'shield',
  tool_call: 'terminal',
  tool_result: 'terminal',
}

const REASON_KEYS: Record<string, MessageKey> = {
  credentials_missing: 'superbot.collab.reason.credentials_missing',
  credentials_rejected: 'superbot.collab.reason.credentials_rejected',
  verification_required: 'superbot.collab.reason.verification_required',
  manual_takeover: 'superbot.collab.reason.manual_takeover',
}

const MAX_HEADLINE_CHARS = 360
const MAX_META_CHARS = 300
const MAX_DETAIL_VALUE_CHARS = 300
const MAX_DETAIL_ROWS = 16

function clip(text: string, max: number): string {
  return text.length <= max ? text : `${text.slice(0, max - 1)}…`
}

export function collabKindKey(kind: string): MessageKey {
  return KIND_KEYS[kind] ?? 'superbot.collab.kind.other'
}

export function collabKindIcon(kind: string): string {
  return KIND_ICONS[kind] ?? 'sparkle'
}

export function collabReasonKey(reason: string): MessageKey {
  return REASON_KEYS[reason] ?? 'superbot.collab.reason.other'
}

/** Mirrored operator events wrap their body under `payload.payload`. */
function eventBody(event: AnviUiEvent): Record<string, unknown> {
  const inner = event.payload.payload
  if (inner && typeof inner === 'object' && !Array.isArray(inner)) {
    return inner as Record<string, unknown>
  }
  return event.payload
}

function plainText(value: unknown): string {
  if (typeof value === 'string') return value
  if (typeof value === 'number' || typeof value === 'boolean') return String(value)
  if (value === null || value === undefined) return ''
  if (Array.isArray(value)) {
    return value
      .map((item) => plainText(item))
      .filter((item) => item !== '')
      .join(', ')
  }
  try {
    return JSON.stringify(value)
  } catch {
    return ''
  }
}

/** Headline text for one event: the host summary, or a safe composed line. */
export function collabEventHeadline(event: AnviUiEvent, t: Translate): string {
  const body = eventBody(event)
  if (event.kind === 'browser_auth_required') {
    const site = plainText(body.displaySite || body.origin)
    const reason = plainText(body.reason)
    const message = plainText(body.message)
    const parts = [
      site ? clip(site, MAX_META_CHARS) : '',
      reason ? t(collabReasonKey(reason)) : '',
      message ? clip(message, MAX_HEADLINE_CHARS) : '',
    ].filter(Boolean)
    if (parts.length > 0) return parts.join(' · ')
  }
  const summary = clip(event.summary.trim(), MAX_HEADLINE_CHARS)
  if (summary) return summary
  return t(collabKindKey(event.kind))
}

/** Secondary line for one event (page URL/title or question context). */
export function collabEventSubline(event: AnviUiEvent): string {
  const body = eventBody(event)
  if (event.kind === 'browser_page_report' || event.kind === 'browser_observation') {
    const url = plainText(body.url)
    const title = plainText(body.title)
    const parts = [title ? clip(title, MAX_META_CHARS) : '', url ? clip(url, MAX_META_CHARS) : '']
      .filter(Boolean)
    if (parts.length > 0) return parts.join(' · ')
  }
  if (event.kind === 'browser_approval_needed') {
    const risk = plainText(body.risk)
    const args = plainText(body.argsSummary)
    return [risk ? `risk: ${clip(risk, 64)}` : '', args ? clip(args, MAX_META_CHARS) : '']
      .filter(Boolean)
      .join(' · ')
  }
  return ''
}

/** Bounded plain-text detail rows from the redacted payload. */
export function collabEventDetailRows(
  event: AnviUiEvent,
): Array<{ key: string; value: string }> {
  const rows: Array<{ key: string; value: string }> = []
  const body = eventBody(event)
  for (const [key, value] of Object.entries(body)) {
    if (rows.length >= MAX_DETAIL_ROWS) break
    if (value === null || value === undefined) continue
    const text = clip(plainText(value), MAX_DETAIL_VALUE_CHARS)
    if (!text) continue
    rows.push({ key: clip(key, 64), value: text })
  }
  return rows
}

function formatMoment(value: number, language: Language): string {
  if (!Number.isFinite(value) || value <= 0) return ''
  const date = new Date(value)
  if (Number.isNaN(date.getTime())) return ''
  return date.toLocaleString(language, {
    month: 'short',
    day: 'numeric',
    hour: '2-digit',
    minute: '2-digit',
  })
}

export function CollabEventCard({
  event,
  language,
  t,
}: {
  event: AnviUiEvent
  language: Language
  t: Translate
}) {
  const headline = collabEventHeadline(event, t)
  const subline = collabEventSubline(event)
  const rows = collabEventDetailRows(event)
  const clock = formatMoment(event.at, language)
  const dateTime = Number.isFinite(event.at) && event.at > 0
    ? new Date(event.at).toISOString()
    : undefined
  return (
    <article
      className="sb-collab-card"
      data-kind={event.kind}
      data-agent={event.agent}
      data-untrusted={event.untrusted ? 'true' : 'false'}
      aria-label={t('superbot.collab.title')}
    >
      <div className="sb-collab-head">
        <span className="sb-collab-kind">
          <Icon name={collabKindIcon(event.kind)} size={12} />
          <span>{t(collabKindKey(event.kind))}</span>
        </span>
        {event.untrusted ? (
          <span
            className="sb-collab-untrusted"
            data-testid={`superbot-collab-untrusted-${event.seq}`}
          >
            {t('superbot.collab.untrusted')}
          </span>
        ) : null}
        {clock ? (
          <time className="sb-collab-time" dateTime={dateTime}>
            {clock}
          </time>
        ) : null}
      </div>
      <p className="sb-collab-summary" data-testid={`superbot-collab-summary-${event.seq}`}>
        {headline}
      </p>
      {subline ? <p className="sb-collab-meta">{subline}</p> : null}
      {rows.length > 0 ? (
        <details className="sb-collab-detail" data-testid={`superbot-collab-detail-${event.seq}`}>
          <summary>{t('superbot.collab.detail')}</summary>
          <dl className="sb-collab-detail-list">
            {rows.map((row, index) => (
              <div key={`${row.key}-${index}`} className="sb-collab-detail-row">
                <dt>{row.key}</dt>
                <dd>{row.value}</dd>
              </div>
            ))}
          </dl>
        </details>
      ) : null}
    </article>
  )
}
