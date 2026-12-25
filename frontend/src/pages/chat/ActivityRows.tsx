// The rows a turn's process is drawn in: one compact line per segment, a
// bordered card once a group is open, and an ordered list of the calls inside.
//
// Presentation only. Nothing here reads the session store, calls the host or
// imports ChatPage: the second layer (arguments, output, the copy control) is
// handed in as children, so the transcript keeps a single owner of that markup
// and folding a row can never run a tool. Numbers arrive as ActivityCounts and
// every word comes from the i18n catalogue.
//
// The name is `ActivityRows`, not a case variant of `turnActivity`: this system
// is case insensitive, so a component module that differs from the projection
// only by case resolves to the projection instead, and the exports below arrive
// missing at runtime.

import { useId, type ComponentProps, type ReactElement, type ReactNode } from 'react'
import Icon from '../../shell/Icon'
import type { Language, MessageKey } from '../../i18n/catalogue'
import { formatToolDuration, type ActivityCounts, type ToolCategory, type ToolStatus } from './turnActivity'

/**
 * The icon names the shell knows.
 *
 * `Icon` takes a plain string, so there is no exported union to import; the
 * prop type is a better source than a second hand-written list.
 */
export type IconName = ComponentProps<typeof Icon>['name']

/**
 * One compact process row: icon, title, optional trailing note, arrow.
 *
 * Collapsed it is a line of text with nothing drawn around it — a turn with ten
 * calls must not stack ten cards in the transcript. `expandable={false}` turns
 * it into plain information: no arrow and no button, so a keyboard user does
 * not stop on a control that cannot do anything.
 */
export function ActivityRow({
  icon,
  label,
  note,
  open,
  onToggle,
  live = false,
  expandable = true,
  testId,
  activityKey,
  children,
}: {
  icon: IconName
  label: string
  note?: string
  open: boolean
  onToggle: () => void
  live?: boolean
  expandable?: boolean
  testId?: string
  /** The `part.key` this row stands for, so focus can come back to it. */
  activityKey?: string
  /**
   * The detail of an open row. Optional because a row is usually a summary the
   * caller expands into a panel of its own; when nothing is passed the row is
   * still a disclosure, it just has nothing to show.
   */
  children?: ReactNode
}): ReactElement {
  const panelId = `${useId()}-panel`
  const head = (
    <>
      <span className="chat-activity-icon">
        <Icon name={icon} size={14} />
      </span>
      <span className="chat-activity-label">{label}</span>
      {live ? <i className="chat-activity-live" aria-hidden="true" /> : null}
      {note ? <span className="chat-activity-note">{note}</span> : null}
      {expandable ? (
        <span className="chat-activity-caret" aria-hidden="true">
          <Icon name="chevron" size={12} />
        </span>
      ) : null}
    </>
  )
  return (
    <div
      className={`chat-activity-row${open && expandable ? ' is-open' : ''}`}
      data-testid={testId}
      data-activity-key={activityKey}
      data-open={open ? 'true' : 'false'}
    >
      {expandable ? (
        <button
          type="button"
          className="chat-activity-row-head"
          aria-expanded={open}
          aria-controls={panelId}
          onClick={onToggle}
        >
          {head}
        </button>
      ) : (
        <div className="chat-activity-row-head">{head}</div>
      )}
      {/* Rendered only while open: a collapsed body would keep its copy button
          in the Tab order while nobody can see it. */}
      {expandable && open ? (
        <div className="chat-activity-row-panel" id={panelId} role="group">
          {children}
        </div>
      ) : null}
    </div>
  )
}

/**
 * The open state of a group: a light card whose head is the toggle.
 *
 * The border is what tells a reader the list under it belongs together; drawn
 * while collapsed it would turn every row into a card again.
 */
export function ActivityPanel({
  icon,
  label,
  note,
  open,
  onToggle,
  children,
  testId,
  activityKey,
}: {
  icon: IconName
  label: string
  note?: string
  open: boolean
  onToggle: () => void
  children: ReactNode
  testId?: string
  /** The group's key, so focus can come back to it after a redraw. */
  activityKey?: string
}): ReactElement {
  const panelId = `${useId()}-panel`
  return (
    <section
      className={`chat-activity-panel${open ? ' is-open' : ''}`}
      data-testid={testId}
      data-activity-key={activityKey}
      data-open={open ? 'true' : 'false'}
    >
      <button
        type="button"
        className="chat-activity-panel-head"
        aria-expanded={open}
        aria-controls={panelId}
        onClick={onToggle}
      >
        <span className="chat-activity-icon">
          <Icon name={icon} size={14} />
        </span>
        <span className="chat-activity-label">{label}</span>
        {note ? <span className="chat-activity-note">{note}</span> : null}
        <span className="chat-activity-caret" aria-hidden="true">
          <Icon name="chevron" size={12} />
        </span>
      </button>
      {open ? (
        <div className="chat-activity-panel-body" id={panelId} role="group">
          {children}
        </div>
      ) : null}
    </section>
  )
}

/** The ordered list the steps of one group live in. */
export function ActivitySteps({ children }: { children: ReactNode }): ReactElement {
  return <ol className="chat-activity-steps">{children}</ol>
}

/** Each state carries its own icon, so a row can be read without the colour. */
export const TOOL_STATUS_ICON: Readonly<Record<ToolStatus, IconName>> = {
  ok: 'check',
  failed: 'xCircle',
  pending: 'clock',
  unknown: 'help',
}

/**
 * One call inside a list: what it did, to what, how it ended.
 *
 * The state stays on the row (`data-status`) whether or not the detail is open,
 * because a failure has to be readable without opening the parent group, let
 * alone this row.
 */
export function ActivityStep({
  icon,
  action,
  target,
  status,
  durationMs,
  note,
  open,
  onToggle,
  expandable = true,
  standalone = false,
  trailing,
  children,
  testId,
  activityKey,
}: {
  icon: IconName
  action: string
  target?: string
  /**
   * How the call ended. Absent for a step that is not a call at all — a burst of
   * reasoning has no exit state, and inventing “done” for it would put a check
   * mark next to words that were never a tool result.
   */
  status?: ToolStatus
  /** Elapsed wall time of the call; omitted when it was never measured. */
  durationMs?: number | null
  /** A trailing count that has its own source, e.g. a reasoning burst's size. */
  note?: string
  open: boolean
  onToggle: () => void
  expandable?: boolean
  /**
   * The row is the whole group: a lone call is drawn without a list around it,
   * so it is a plain block rather than an `li` with no `ol` to belong to.
   */
  standalone?: boolean
  /** A slot for later counts that have a trustworthy source; nothing fills it yet. */
  trailing?: ReactNode
  /** The second layer: arguments and output, passed in by the caller. */
  children?: ReactNode
  testId?: string
  /** The `part.key` of this call, so focus and tests can find the row again. */
  activityKey?: string
}): ReactElement {
  const panelId = `${useId()}-panel`
  const Row = standalone ? 'div' : 'li'
  const row = (
    <>
      <span className="chat-activity-icon">
        <Icon name={icon} size={14} />
      </span>
      <span className="chat-activity-step-action">{action}</span>
      {target ? (
        <span className="chat-activity-step-target" title={target}>
          {target}
        </span>
      ) : null}
      {note ? <span className="chat-activity-note">{note}</span> : null}
      {trailing ? <span className="chat-activity-step-trailing">{trailing}</span> : null}
      {status ? (
        <span className="chat-activity-step-status" data-testid="chat-tool-status">
          {formatToolDuration(durationMs) ? (
            <span className="chat-activity-step-duration">{formatToolDuration(durationMs)}</span>
          ) : null}
          <span
            className="chat-activity-step-status-icon"
            data-icon={TOOL_STATUS_ICON[status]}
          >
            <Icon name={TOOL_STATUS_ICON[status]} size={12} />
          </span>
        </span>
      ) : null}
      {expandable ? (
        <span className="chat-activity-caret" aria-hidden="true">
          <Icon name="chevron" size={12} />
        </span>
      ) : null}
    </>
  )
  return (
    <Row
      className={`chat-activity-step${open && expandable ? ' is-open' : ''}`}
      data-status={status}
      data-testid={testId}
      data-activity-key={activityKey}
    >
      {expandable ? (
        <button
          type="button"
          className="chat-activity-step-row"
          aria-expanded={open}
          aria-controls={panelId}
          onClick={onToggle}
        >
          {row}
        </button>
      ) : (
        <div className="chat-activity-step-row">{row}</div>
      )}
      {expandable && open ? (
        <div className="chat-activity-step-body" id={panelId} role="group">
          {children}
        </div>
      ) : null}
    </Row>
  )
}

/** The order the categories are listed in, whatever their counts. */
const CATEGORY_ORDER: readonly ToolCategory[] = ['read', 'command', 'search', 'edit', 'other']

/**
 * A category's phrase once its calls are known to have finished, and the plain
 * count used when one of them failed or never answered.
 *
 * The two families exist because "执行了 3 条命令" is a claim: with a failure
 * in the same row the reader would take it as "all three worked".
 */
const DONE_STEM: Readonly<Record<ToolCategory, string>> = {
  command: 'chat.activity.ran',
  read: 'chat.activity.read',
  search: 'chat.activity.searched',
  edit: 'chat.activity.edited',
  other: 'chat.activity.toolCalls',
}

const COUNT_STEM: Readonly<Record<ToolCategory, string>> = {
  command: 'chat.activity.commandCalls',
  read: 'chat.activity.readCalls',
  search: 'chat.activity.searchCalls',
  edit: 'chat.activity.editCalls',
  other: 'chat.activity.toolCalls',
}

const PLURAL_RULES = new Map<Language, Intl.PluralRules>()

function pluralRules(language: Language): Intl.PluralRules {
  const existing = PLURAL_RULES.get(language)
  if (existing) return existing
  const created = new Intl.PluralRules(language)
  PLURAL_RULES.set(language, created)
  return created
}

/** Every counted phrase exists as `_one` and `_other`; pick per language. */
function counted(
  stem: string,
  count: number,
  language: Language,
  t: (key: MessageKey, params?: Record<string, string | number>) => string,
): string {
  const form = pluralRules(language).select(count) === 'one' ? 'one' : 'other'
  return t(`${stem}_${form}` as MessageKey, { count })
}

/**
 * Sentence case for a line built from several phrases.
 *
 * The catalogue writes English verbs in lower case so that two actions joined
 * by a comma stay one sentence; only the first word of the finished line is
 * capitalised. It is a no-op for Chinese, and for a line that starts with a
 * number or an already-capitalised word.
 */
function sentence(text: string): string {
  const head = text.slice(0, 1)
  const upper = head.toUpperCase()
  return upper === head ? text : upper + text.slice(1)
}

/**
 * One row's worth of text for one node's counts.
 *
 * Only what the counts can prove is said: how many calls there were, what kind
 * and how they ended. Nothing is derived from arguments, output or elapsed
 * time, so a long build never claims to have been slow and a quiet tool never
 * claims to have changed a file.
 *
 * Returns an empty string when there is nothing to describe; the caller then
 * draws no row at all rather than an empty one.
 */
export function describeActivity(
  counts: ActivityCounts,
  phase: 'live' | 'completed' | 'aborted' | 'failed',
  t: (key: MessageKey, params?: Record<string, string | number>) => string,
  language: Language,
): string {
  if (counts.tools === 0) {
    if (counts.thinking === 0) return ''
    return sentence(
      t(phase === 'live' ? 'chat.activity.thinkingLive' : 'chat.activity.thinking'),
    )
  }
  const list = t('chat.activity.listSeparator')
  const clause = t('chat.activity.clauseSeparator')
  const unresolved = counts.failed + counts.unknown
  // "Ran 3 commands" is a claim about the whole row. Only a turn the ledger
  // calls completed may make it; an aborted or failed turn keeps the neutral
  // counting words even when every call in this row returned, and a row that
  // still holds an unresolved call never reads as finished.
  const settled = phase === 'completed' || phase === 'live'
  const finished = settled && unresolved === 0 && counts.pending === 0
  // A settled row that contains a failure still counts every call it made —
  // failed ones included — and says how many failed. The failed card remains
  // outside the row, but the sentence must not claim only the successes.
  const countedDone = settled && counts.pending === 0 && counts.unknown === 0
  const present = CATEGORY_ORDER.map((category) => ({ category, count: counts[category] })).filter(
    (entry) => entry.count > 0,
  )

  // A run still in flight reports what landed and what is moving. Listing the
  // categories here would count the running call twice.
  if (counts.pending > 0 && unresolved === 0) {
    const single = present.length === 1 ? present[0].category : null
    if (counts.ok === 0) {
      return sentence(
        single === 'command' ? t('chat.activity.runningCommand') : t('chat.activity.runningTool'),
      )
    }
    return sentence(
      single === 'command'
        ? t('chat.activity.commandsDoneRunning', { done: counts.ok, running: counts.pending })
        : t('chat.activity.stepsDoneRunning', { done: counts.ok, running: counts.pending }),
    )
  }
  // Two primary actions at most: a row is a line, not a table.
  let shown = present
  let remainder = 0
  if (present.length > 2) {
    const ranked = [...present].sort(
      (a, b) => b.count - a.count || CATEGORY_ORDER.indexOf(a.category) - CATEGORY_ORDER.indexOf(b.category),
    )
    const keep = new Set(ranked.slice(0, 2).map((entry) => entry.category))
    shown = present.filter((entry) => keep.has(entry.category))
    remainder = present
      .filter((entry) => !keep.has(entry.category))
      .reduce((total, entry) => total + entry.count, 0)
  }

  const stem = countedDone || finished ? DONE_STEM : COUNT_STEM
  const segments = shown.map((entry) => counted(stem[entry.category], entry.count, language, t))
  if (remainder > 0) segments.push(counted('chat.activity.remainder', remainder, language, t))
  let line = segments.join(list)
  // Say how many of the counted calls failed; the row still totals all calls.
  if (counts.failed > 0 && line) {
    line += clause + t('chat.activity.failedSuffix', { count: counts.failed })
  } else if (unresolved > 0 && counts.ok > 0) {
    line += clause + t('chat.activity.alsoSucceeded', { count: counts.ok })
  }
  if (counts.pending > 0) {
    line += clause + t('chat.activity.runningSuffix', { count: counts.pending })
  }
  return sentence(line)
}

/**
 * The icon of a folded row.
 *
 * One file shape for reading, a sparkle for reasoning, the terminal for
 * everything else — mixed work of any kind is shell work more often than not,
 * and a row that switched icons as counts arrived would flicker.
 */
export function activityIcon(counts: ActivityCounts): IconName {
  if (counts.tools === 0) return 'sparkle'
  const kinds = CATEGORY_ORDER.filter((category) => counts[category] > 0)
  if (kinds.length === 1 && kinds[0] === 'read') return 'file'
  return 'terminal'
}

const ACTION_KEY: Readonly<Record<ToolCategory, MessageKey>> = {
  command: 'chat.activity.action.command',
  read: 'chat.activity.action.read',
  search: 'chat.activity.action.search',
  edit: 'chat.activity.action.edit',
  other: 'chat.activity.action.other',
}

/** The verb in front of a step's target. */
export function stepAction(category: ToolCategory, t: (key: MessageKey) => string): string {
  return t(ACTION_KEY[category])
}
