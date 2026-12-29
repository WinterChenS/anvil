// One strict chronological Anvi timeline built from host state only.
//
// The host persists timestamps and anchors for messages, tasks, approvals and
// pending decisions. The UI never invents an order by keyword/text matching or
// by attaching cards to the latest reply: it places every real item at its own
// conversation-time position, with deterministic fallbacks for older state
// whose anchors/timestamps are absent. Host message array order stays
// authoritative: persisted message timestamps are normalized monotonically so
// a stale or clock-jumped timestamp can never move a later message above an
// earlier one.

import type {
  SuperbotApproval,
  SuperbotCompaction,
  SuperbotMessage,
  SuperbotPending,
  SuperbotSnapshot,
  SuperbotTask,
} from './client'
import type { AnviUiEvent } from './anviClient'

export type ApprovalDecision = 'approve' | 'reject'

/** Synthetic anchor key for cards created without an assistant reply. */
export const SYNTHETIC_APPROVAL_ATTACH = 'superbot:approval-synthetic'

// Optimistic state for a selected approval choice. The host resolves
// approvals through `decide` and persists the decision in `approvalHistory`;
// this keeps the choice immediately visible while the command is in flight.
export interface LocalChoice {
  approval: SuperbotApproval
  decision: ApprovalDecision
  attachTo: string
  phase: 'pending' | 'selected'
}

export interface BubbleChoiceEntry {
  approval: SuperbotApproval
  selected: ApprovalDecision | null
  resolved: boolean
  expired?: boolean
  source: 'local' | 'host'
}

// Optimistic state for a chosen pending option. The host removes the pending
// item, records the choice in `pendingHistory` and appends the real user echo.
export interface LocalPendingChoice {
  pending: SuperbotPending
  selectedIndex: number
  phase: 'pending' | 'selected'
  expired: boolean
}

export interface PendingBubbleEntry {
  pending: SuperbotPending
  selectedIndex: number | null
  resolved: boolean
  expired: boolean
  source: 'local' | 'host'
  optimisticEcho: string | null
}

export interface TimelineApprovalEcho {
  kind: 'approval'
  id: string
  selected: ApprovalDecision
  source: 'local' | 'host'
}

export interface TimelinePendingEcho {
  kind: 'pending'
  id: string
  text: string
}

export type TimelineEcho = TimelineApprovalEcho | TimelinePendingEcho

export type TimelineEntry =
  | {
      kind: 'message'
      key: string
      message: SuperbotMessage
      approvals: BubbleChoiceEntry[]
      pendings: PendingBubbleEntry[]
    }
  | { kind: 'tasks'; key: string; tasks: SuperbotTask[] }
  | {
      kind: 'synthetic'
      key: string
      approvals: BubbleChoiceEntry[]
      pendings: PendingBubbleEntry[]
    }
  | { kind: 'echo'; key: string; echo: TimelineEcho }
  | { kind: 'compaction'; key: string; compaction: SuperbotCompaction }
  | { kind: 'collab'; key: string; event: AnviUiEvent }

type SortMeta = { sortTime: number; gap: number; stage: number; minor: number }

interface PlannedItem {
  meta: SortMeta
  key: string
  entry: TimelineEntry
}

interface ApprovalPlan {
  entry: BubbleChoiceEntry
  target: string
  /** Time for a synthetic bucket when the card has no assistant anchor. */
  syntheticTime: number
  /** Real decision time for host-persisted echoes. */
  echoTime?: number
}

interface PendingPlan {
  entry: PendingBubbleEntry
  target: string
  syntheticTime: number
}

const MESSAGE_STAGE = 1
// Compaction markers sit at their own timestamp: after a message with the same
// time, before tasks, synthetic cards and echoes, keeping every existing
// relative order intact.
const COMPACTION_STAGE = 2
const TASK_STAGE = 3
const SYNTHETIC_STAGE = 4
const ECHO_STAGE = 5
// Collaboration events join the same chronological order at their real host
// timestamp, after chat/task/echo entries recorded at the same instant.
const COLLAB_STAGE = 6

/** Maximum collaboration cards rendered inline in the chat timeline. */
export const MAX_TIMELINE_COLLAB_EVENTS = 50

// Chat messages are already bubbles in the timeline; only meaningful
// collaboration kinds become inline cards. High-frequency progress mirrors
// (`browser_observation`) and unknown kinds stay out of the chat timeline (the
// audit tab still lists every persisted event).
const TIMELINE_COLLAB_KINDS = new Set([
  'browser_page_report',
  'browser_question',
  'browser_auth_required',
  'browser_approval_needed',
  'browser_done',
  'browser_blocked',
  'browser_failed',
  'task_status',
  'plan_updated',
  'workspace_change',
  'approval_requested',
  'approval_decided',
  'audit',
  'tool_call',
  'tool_result',
])

/** Filter and bound the host collaboration events shown inline in the chat. */
export function selectTimelineCollabEvents(events: AnviUiEvent[]): AnviUiEvent[] {
  const matching = events.filter((event) => TIMELINE_COLLAB_KINDS.has(event.kind))
  const bounded = matching.slice(-MAX_TIMELINE_COLLAB_EVENTS)
  return [...bounded].sort((left, right) => {
    if (left.at !== right.at) return left.at - right.at
    return left.seq - right.seq
  })
}

export function buildSuperbotTimeline(
  snapshot: SuperbotSnapshot,
  localChoices: Record<string, LocalChoice>,
  localPendingChoices: Record<string, LocalPendingChoice>,
  collabEvents: AnviUiEvent[] = [],
): TimelineEntry[] {
  // Host message order is authoritative for ties and is chronological by
  // construction; timestamps still place tasks/cards/echoes between messages.
  // Effective times are monotonic in host order: a later message inherits the
  // previous effective time when its own persisted timestamp is stale, so
  // host array order always wins over a non-monotonic raw timestamp.
  const ordered = snapshot.messages
  const messageIndex = new Map<string, number>()
  const effectiveTimes: number[] = []
  let previousEffective = 0
  ordered.forEach((message, index) => {
    messageIndex.set(message.id, index)
    const raw = Number.isFinite(message.at) && message.at > 0 ? message.at : previousEffective
    previousEffective = Math.max(previousEffective, raw)
    effectiveTimes.push(previousEffective)
  })
  const lastAssistantId =
    [...ordered].reverse().find((message) => message.role === 'assistant')?.id ?? null
  const lastMessageAt = effectiveTimes.length > 0 ? effectiveTimes[effectiveTimes.length - 1] : 0
  const lastMessageIndex = ordered.length - 1
  const fallbackTime = lastMessageAt

  const gapAt = (time: number): number => {
    let gap = -1
    effectiveTimes.forEach((effectiveAt, index) => {
      if (effectiveAt <= time) gap = index
    })
    return gap
  }
  const syntheticTimeOf = (value?: number): number =>
    typeof value === 'number' && Number.isFinite(value) && value > 0 ? value : fallbackTime

  const minorCounters = new Map<string, number>()
  const nextMinor = (gap: number, stage: number): number => {
    const key = `${gap}:${stage}`
    const value = minorCounters.get(key) ?? 0
    minorCounters.set(key, value + 1)
    return value
  }

  // -----------------------------------------------------------------------
  // Approval cards: live approvals, persisted history, local optimistic state.
  // Precedence: live approval > anchored host history > local fallback.
  // -----------------------------------------------------------------------

  const approvalPlans: ApprovalPlan[] = []
  const seenApprovals = new Set<string>()
  const liveApprovalIds = new Set(snapshot.approvals.map((approval) => approval.id))

  for (const approval of snapshot.approvals) {
    const local = localChoices[approval.id]
    let target: string
    if (approval.anchorMessageId === undefined) {
      // Older host snapshot without the field: deterministic legacy placement.
      target = lastAssistantId ?? SYNTHETIC_APPROVAL_ATTACH
      if (lastAssistantId && !messageIndex.has(lastAssistantId)) {
        target = SYNTHETIC_APPROVAL_ATTACH
      }
    } else if (approval.anchorMessageId === null) {
      target = SYNTHETIC_APPROVAL_ATTACH
    } else {
      target = messageIndex.has(approval.anchorMessageId)
        ? approval.anchorMessageId
        : SYNTHETIC_APPROVAL_ATTACH
    }
    approvalPlans.push({
      entry: {
        approval,
        selected: local?.phase === 'pending' ? local.decision : null,
        resolved: false,
        source: 'local',
      },
      target,
      syntheticTime: syntheticTimeOf(approval.createdAt),
    })
    seenApprovals.add(approval.id)
  }

  for (const history of snapshot.approvalHistory) {
    if (liveApprovalIds.has(history.id) || seenApprovals.has(history.id)) continue
    const anchorId = history.anchorMessageId
    const anchored = typeof anchorId === 'string' && messageIndex.has(anchorId)
    // Null/unknown anchors stay in the approval-history tab only, matching the
    // legacy behavior for orphaned records.
    if (!anchored) continue
    const selected: ApprovalDecision | null =
      history.decision === 'approved'
        ? 'approve'
        : history.decision === 'rejected'
          ? 'reject'
          : null
    approvalPlans.push({
      entry: {
        approval: {
          id: history.id,
          title: history.title,
          preview: history.preview,
          expiresAt: history.decidedAt,
        },
        selected,
        resolved: true,
        expired: history.decision === 'expired',
        source: 'host',
      },
      target: anchorId,
      syntheticTime: syntheticTimeOf(history.decidedAt),
      echoTime: history.decidedAt,
    })
    seenApprovals.add(history.id)
  }

  for (const choice of Object.values(localChoices)) {
    if (liveApprovalIds.has(choice.approval.id) || seenApprovals.has(choice.approval.id)) continue
    const attach = choice.attachTo
    const target =
      attach !== SYNTHETIC_APPROVAL_ATTACH && messageIndex.has(attach) ? attach : SYNTHETIC_APPROVAL_ATTACH
    approvalPlans.push({
      entry: {
        approval: { ...choice.approval },
        selected: choice.decision,
        resolved: true,
        source: 'local',
      },
      target,
      syntheticTime: syntheticTimeOf(choice.approval.createdAt),
    })
    seenApprovals.add(choice.approval.id)
  }

  // -----------------------------------------------------------------------
  // Pending cards: live pending, local optimistic state, persisted history.
  // -----------------------------------------------------------------------

  const pendingPlans: PendingPlan[] = []
  const seenPendings = new Set<string>()
  const livePendingIds = new Set(snapshot.pending.map((item) => item.id))

  const targetOfPendingAnchor = (anchor: string | null): string =>
    anchor && messageIndex.has(anchor) ? anchor : SYNTHETIC_APPROVAL_ATTACH

  for (const item of snapshot.pending) {
    const local = localPendingChoices[item.id]
    const selectedIndex = local && !local.expired ? local.selectedIndex : null
    const optimisticEcho =
      local && local.phase === 'pending' && !local.expired
        ? (item.options[local.selectedIndex] ?? null)
        : null
    pendingPlans.push({
      entry: {
        pending: item,
        selectedIndex,
        resolved: Boolean(local && !local.expired),
        expired: Boolean(local?.expired),
        source: local ? 'local' : 'host',
        optimisticEcho,
      },
      target: targetOfPendingAnchor(item.anchorMessageId),
      syntheticTime: syntheticTimeOf(item.at),
    })
    seenPendings.add(item.id)
  }

  for (const choice of Object.values(localPendingChoices)) {
    const id = choice.pending.id
    if (seenPendings.has(id)) continue
    if (snapshot.pendingHistory.some((entry) => entry.id === id)) continue
    if (choice.expired && !livePendingIds.has(id)) continue
    pendingPlans.push({
      entry: {
        pending: choice.pending,
        selectedIndex: choice.expired ? null : choice.selectedIndex,
        resolved: !choice.expired,
        expired: choice.expired,
        source: 'local',
        optimisticEcho: null,
      },
      target: targetOfPendingAnchor(choice.pending.anchorMessageId),
      syntheticTime: syntheticTimeOf(choice.pending.at),
    })
    seenPendings.add(id)
  }

  for (const history of snapshot.pendingHistory) {
    if (livePendingIds.has(history.id) || seenPendings.has(history.id)) continue
    const entry: PendingBubbleEntry = {
      pending: {
        id: history.id,
        title: history.title,
        background: history.background,
        options: history.options,
        next: history.next,
        at: history.at,
        anchorMessageId: history.anchorMessageId,
      },
      selectedIndex: history.selectedIndex,
      resolved: true,
      expired: false,
      source: 'host',
      optimisticEcho: null,
    }
    pendingPlans.push({
      entry,
      target: targetOfPendingAnchor(history.anchorMessageId),
      syntheticTime: syntheticTimeOf(history.at),
    })
    seenPendings.add(history.id)
  }

  // -----------------------------------------------------------------------
  // Assemble items: messages, synthetic buckets, task groups and echoes.
  // -----------------------------------------------------------------------

  const items: PlannedItem[] = []

  const approvalsByTarget = new Map<string, BubbleChoiceEntry[]>()
  const pendingsByTarget = new Map<string, PendingBubbleEntry[]>()
  const syntheticBuckets = new Map<
    number,
    { approvals: BubbleChoiceEntry[]; pendings: PendingBubbleEntry[] }
  >()
  const bucketFor = (time: number) => {
    let bucket = syntheticBuckets.get(time)
    if (!bucket) {
      bucket = { approvals: [], pendings: [] }
      syntheticBuckets.set(time, bucket)
    }
    return bucket
  }
  for (const plan of approvalPlans) {
    if (plan.target === SYNTHETIC_APPROVAL_ATTACH) {
      bucketFor(plan.syntheticTime).approvals.push(plan.entry)
    } else {
      const list = approvalsByTarget.get(plan.target) ?? []
      list.push(plan.entry)
      approvalsByTarget.set(plan.target, list)
    }
  }
  for (const plan of pendingPlans) {
    if (plan.target === SYNTHETIC_APPROVAL_ATTACH) {
      bucketFor(plan.syntheticTime).pendings.push(plan.entry)
    } else {
      const list = pendingsByTarget.get(plan.target) ?? []
      list.push(plan.entry)
      pendingsByTarget.set(plan.target, list)
    }
  }

  ordered.forEach((message, index) => {
    const key = `message:${message.id}`
    items.push({
      meta: { sortTime: effectiveTimes[index], gap: index, stage: MESSAGE_STAGE, minor: 0 },
      key,
      entry: {
        kind: 'message',
        key,
        message,
        approvals: approvalsByTarget.get(message.id) ?? [],
        pendings: pendingsByTarget.get(message.id) ?? [],
      },
    })
  })

  // Compaction markers are host-recorded separator rows placed at their real
  // completion time; ties at one timestamp stay in host list order.
  for (const compaction of snapshot.context?.compactions ?? []) {
    const gap = gapAt(compaction.at)
    const key = `compaction:${compaction.id}`
    items.push({
      meta: {
        sortTime: compaction.at,
        gap,
        stage: COMPACTION_STAGE,
        minor: nextMinor(gap, COMPACTION_STAGE),
      },
      key,
      entry: { kind: 'compaction', key, compaction },
    })
  }

  const bucketTimes = [...syntheticBuckets.keys()].sort((a, b) => a - b)
  for (const time of bucketTimes) {
    const bucket = syntheticBuckets.get(time)!
    const gap = gapAt(time)
    const ids = [
      ...bucket.approvals.map((entry) => `a:${entry.approval.id}`),
      ...bucket.pendings.map((entry) => `p:${entry.pending.id}`),
    ].join(',')
    const key = `synthetic:${ids}`
    items.push({
      meta: {
        sortTime: time,
        gap,
        stage: SYNTHETIC_STAGE,
        minor: nextMinor(gap, SYNTHETIC_STAGE),
      },
      key,
      entry: {
        kind: 'synthetic',
        key,
        approvals: bucket.approvals,
        pendings: bucket.pendings,
      },
    })
  }

  // Work cards inline: anchored tasks group under their assistant reply, real
  // timestamps sort unanchored tasks, and legacy tasks without either fall back
  // deterministically to the end of the recorded messages.
  const inlineTasks = snapshot.tasks.filter(
    (task) => !(task.status === 'awaiting_approval' && snapshot.approvals.length > 0),
  )
  const taskGroups = new Map<string, { tasks: SuperbotTask[]; time: number; gap: number }>()
  for (const task of inlineTasks) {
    const anchorId = task.anchorMessageId
    let groupKey: string
    let time: number
    let gap: number
    if (typeof anchorId === 'string' && messageIndex.has(anchorId)) {
      const index = messageIndex.get(anchorId)!
      groupKey = `anchor:${anchorId}`
      time = effectiveTimes[index]
      gap = index
    } else if (typeof task.createdAt === 'number' && task.createdAt > 0) {
      groupKey = `created:${task.createdAt}`
      time = task.createdAt
      gap = gapAt(task.createdAt)
    } else {
      groupKey = 'legacy'
      time = fallbackTime
      gap = lastMessageIndex
    }
    const group = taskGroups.get(groupKey) ?? { tasks: [], time, gap }
    group.tasks.push(task)
    taskGroups.set(groupKey, group)
  }
  for (const group of taskGroups.values()) {
    const key = `tasks:${group.tasks.map((task) => task.id).join(',')}`
    items.push({
      meta: {
        sortTime: group.time,
        gap: group.gap,
        stage: TASK_STAGE,
        minor: nextMinor(group.gap, TASK_STAGE),
      },
      key,
      entry: { kind: 'tasks', key, tasks: group.tasks },
    })
  }

  // Echoes: host approval echoes at their real decision time; optimistic local
  // echoes stay next to the card they resolve until host state confirms them.
  for (const plan of approvalPlans) {
    const entry = plan.entry
    if (entry.selected === null) continue
    const source = entry.source === 'host' ? 'host' : 'local'
    const echo: TimelineApprovalEcho = {
      kind: 'approval',
      id: entry.approval.id,
      selected: entry.selected,
      source,
    }
    const key = `echo:approval:${entry.approval.id}`
    let meta: SortMeta
    if (plan.target !== SYNTHETIC_APPROVAL_ATTACH && messageIndex.has(plan.target)) {
      const index = messageIndex.get(plan.target)!
      if (source === 'host' && plan.echoTime !== undefined) {
        const gap = gapAt(plan.echoTime)
        meta = {
          sortTime: plan.echoTime,
          gap,
          stage: ECHO_STAGE,
          minor: nextMinor(gap, ECHO_STAGE),
        }
      } else {
        meta = {
          sortTime: effectiveTimes[index],
          gap: index,
          stage: ECHO_STAGE,
          minor: nextMinor(index, ECHO_STAGE),
        }
      }
    } else {
      const gap = gapAt(plan.syntheticTime)
      meta = {
        sortTime: plan.syntheticTime,
        gap,
        stage: ECHO_STAGE,
        minor: nextMinor(gap, ECHO_STAGE),
      }
    }
    items.push({ meta, key, entry: { kind: 'echo', key, echo } })
  }

  for (const plan of pendingPlans) {
    const entry = plan.entry
    if (entry.optimisticEcho === null) continue
    const echo: TimelinePendingEcho = {
      kind: 'pending',
      id: entry.pending.id,
      text: entry.optimisticEcho,
    }
    const key = `echo:pending:${entry.pending.id}`
    let meta: SortMeta
    if (plan.target !== SYNTHETIC_APPROVAL_ATTACH && messageIndex.has(plan.target)) {
      const index = messageIndex.get(plan.target)!
      meta = {
        sortTime: effectiveTimes[index],
        gap: index,
        stage: ECHO_STAGE,
        minor: nextMinor(index, ECHO_STAGE),
      }
    } else {
      const gap = gapAt(plan.syntheticTime)
      meta = {
        sortTime: plan.syntheticTime,
        gap,
        stage: ECHO_STAGE,
        minor: nextMinor(gap, ECHO_STAGE),
      }
    }
    items.push({ meta, key, entry: { kind: 'echo', key, echo } })
  }

  // Collaboration events: host-persisted operator/plan/approval/audit events
  // sit at their real timestamp, newest kept when the page is huge.
  for (const event of selectTimelineCollabEvents(collabEvents)) {
    const at = Number.isFinite(event.at) && event.at > 0 ? event.at : fallbackTime
    const gap = gapAt(at)
    const key = `collab:${event.seq}`
    items.push({
      meta: {
        sortTime: at,
        gap,
        stage: COLLAB_STAGE,
        minor: nextMinor(gap, COLLAB_STAGE),
      },
      key,
      entry: { kind: 'collab', key, event },
    })
  }

  items.sort((a, b) => {
    if (a.meta.sortTime !== b.meta.sortTime) return a.meta.sortTime - b.meta.sortTime
    if (a.meta.gap !== b.meta.gap) return a.meta.gap - b.meta.gap
    if (a.meta.stage !== b.meta.stage) return a.meta.stage - b.meta.stage
    if (a.meta.minor !== b.meta.minor) return a.meta.minor - b.meta.minor
    return a.key < b.key ? -1 : a.key > b.key ? 1 : 0
  })
  return items.map((item) => item.entry)
}

