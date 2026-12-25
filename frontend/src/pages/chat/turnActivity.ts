// One turn's parts, projected into the rows the transcript draws.
//
// The projection is a single left-to-right scan of the original parts, run
// again for every phase: nothing is regrouped from an earlier projection. A
// node never copies, reorders or rewrites a part, it points at it, so flattening
// a projection returns the input with the same order, the same keys and the
// same object references. That invariant is what keeps the transcript, the
// stored answer, the tool cards and the approval rows all reading one dataset —
// collapsing a row here must not change what the turn actually contains.
//
// No text is produced here. Labels, plurals and punctuation belong to the
// component and its i18n catalogue; this module only decides structure,
// categories and numbers, and never guesses from rendered strings, arguments,
// command lines or output.

import type { RunStatus } from '../../chat/client'
import type { LiveTool, TurnPart } from '../../chat/useChatSession'

/**
 * Where the turn stands, as the caller established it.
 *
 * `unverified` is the escape hatch for a transcript whose state cannot be
 * trusted (no runId, a ledger that has not caught up, mixed runIds): the caller
 * decides that and asks for the untouched rows.
 */
export type ActivityPhase = 'live' | 'completed' | 'aborted' | 'failed' | 'unverified'

/** The parts that can be folded into a process row. */
export type ProcessPart = Extract<TurnPart, { kind: 'thinking' | 'tool' }>

/** A call whose result is known: it may be drawn as a step inside a group. */
export type ToolPart = Extract<TurnPart, { kind: 'tool' }>

/**
 * The phase a stored run's status is worth.
 *
 * Only an explicit `completed` earns the finished wording: a ledger that has
 * not caught up, a record older than the status field, or a turn this build has
 * never heard of all read as `unverified`, which keeps the rows exactly as they
 * are instead of guessing from the shape of the turn. `running` is the live
 * phase because the transcript really is still producing this turn.
 */
export function runPhase(status: RunStatus | 'unknown' | undefined): ActivityPhase {
  switch (status) {
    case 'running':
      return 'live'
    case 'completed':
      return 'completed'
    case 'aborted':
      return 'aborted'
    case 'failed':
      return 'failed'
    default:
      return 'unverified'
  }
}

/**
 * One display row.
 *
 * `original` is the untouched path: text, steer, extension questions, context
 * compaction, sub-agent hand-offs and any tool that must stay visible.
 */
export type DisplayNode =
  | { kind: 'original'; part: TurnPart }
  | { kind: 'batch'; key: string; members: readonly ProcessPart[] }
  | {
      kind: 'summary'
      key: string
      members: readonly ProcessPart[]
      /**
       * The calls that closed this group and had to stay visible on their own.
       *
       * They are not members — the step list below the row is exactly the calls
       * that fitted — but the line must not read as an all-clear while a failed
       * call sits next to it, so the sentence reports them.
       */
      peeled?: readonly ToolPart[]
    }

/** What a tool call is, judged only by its verified name. */
export type ToolCategory = 'command' | 'read' | 'search' | 'edit' | 'other'

/** The four states a tool call can be displayed in. */
export type ToolStatus = 'ok' | 'failed' | 'pending' | 'unknown'

type NamedCategory = Exclude<ToolCategory, 'other'>

/**
 * Tool names the host has verified, grouped by what they do.
 *
 * The list is deliberately closed. A tool's arguments, its command text and its
 * output say nothing reliable about the work: one shell call can hide several
 * commands behind pipes and newlines, and an unknown tool may be anything. A
 * name that is not listed counts as `other` rather than being guessed at.
 */
const TOOL_NAMES: Readonly<Record<NamedCategory, readonly string[]>> = {
  command: ['command', 'bash', 'shell', 'run', 'exec'],
  read: ['read', 'view', 'cat', 'open'],
  search: ['search', 'grep', 'glob', 'find'],
  edit: ['edit', 'write', 'patch', 'apply_patch', 'create'],
}

const CATEGORY_BY_NAME = new Map<string, ToolCategory>(
  (Object.keys(TOOL_NAMES) as NamedCategory[]).flatMap((category) =>
    TOOL_NAMES[category].map((name) => [name, category] as const),
  ),
)

/** Which kind of work a verified tool name does. Never reads the arguments. */
export function toolCategory(name: string): ToolCategory {
  return CATEGORY_BY_NAME.get(name.trim().toLowerCase()) ?? 'other'
}

/**
 * A call's state, with the turn's phase deciding the unresolved case.
 *
 * A call without a result is only *waiting* while the turn it belongs to is
 * still running; once the turn is over it will never get a result, and showing
 * it as running is how a crashed run ends up with a spinner on screen forever.
 */
/**
 * How long a call took, in the compact form a row can carry.
 *
 * Sub-second calls stay in whole milliseconds (`487ms`); longer ones keep one
 * decimal of a second (`1.4s`) and minutes are split (`1m 2s`). A missing or
 * invalid measurement is an empty string, never a made-up zero.
 */
export function formatToolDuration(ms: number | null | undefined): string {
  if (ms === null || ms === undefined || !Number.isFinite(ms)) return ''
  const safe = Math.max(0, ms)
  if (safe < 1000) return `${Math.round(safe)}ms`
  if (safe < 60_000) return `${(safe / 1000).toFixed(1)}s`
  const minutes = Math.floor(safe / 60_000)
  const seconds = Math.floor((safe % 60_000) / 1000)
  return `${minutes}m ${seconds}s`
}

export function toolStatus(tool: Pick<LiveTool, 'ok'>, phase: ActivityPhase): ToolStatus {
  if (tool.ok === true) return 'ok'
  if (tool.ok === false) return 'failed'
  return phase === 'live' ? 'pending' : 'unknown'
}

/**
 * The numbers a folded row is allowed to show.
 *
 * Flat fields rather than nested maps so a label can read them directly. Every
 * field counts this node only: a folded row never speaks for calls that were
 * peeled out of it as their own rows.
 */
export interface ActivityCounts {
  readonly thinking: number
  readonly tools: number
  readonly ok: number
  readonly failed: number
  readonly pending: number
  readonly unknown: number
  readonly command: number
  readonly read: number
  readonly search: number
  readonly edit: number
  readonly other: number
}

function emptyCounts(): { -readonly [K in keyof ActivityCounts]: number } {
  return {
    thinking: 0,
    tools: 0,
    ok: 0,
    failed: 0,
    pending: 0,
    unknown: 0,
    command: 0,
    read: 0,
    search: 0,
    edit: 0,
    other: 0,
  }
}

/** Count the parts of one display node. Never spans nodes. */
export function countParts(parts: readonly TurnPart[], phase: ActivityPhase): ActivityCounts {
  const counts = emptyCounts()
  for (const part of parts) {
    if (part.kind === 'thinking') {
      counts.thinking += 1
      continue
    }
    if (part.kind !== 'tool') continue
    counts.tools += 1
    counts[toolStatus(part.tool, phase)] += 1
    counts[toolCategory(part.tool.name)] += 1
  }
  return counts
}

/** Count a node's own content: its members, or the single part it kept as is. */
export function countNode(node: DisplayNode, phase: ActivityPhase): ActivityCounts {
  return countParts(node.kind === 'original' ? [node.part] : node.members, phase)
}

/** Expand a projection back into parts, in order. */
export function flattenActivity(nodes: readonly DisplayNode[]): readonly TurnPart[] {
  const parts: TurnPart[] = []
  for (const node of nodes) {
    if (node.kind === 'original') {
      parts.push(node.part)
      continue
    }
    for (const member of node.members) parts.push(member)
  }
  return parts
}

function hasImages(tool: LiveTool): boolean {
  return (tool.images?.length ?? 0) > 0
}

/** Keys whose value names a file or a place, drawn by its last segment only. */
const TARGET_PATH_KEYS = ['path', 'file_path', 'filePath', 'target'] as const

/** A row is one line: anything longer is cut here, never wrapped. */
const TARGET_LIMIT = 80

/**
 * The last segment of a path, with both separators accepted.
 *
 * A step row is inside the conversation, next to the avatar and the answer:
 * `D:/project/.../mt06-package.md` says nothing a reader needs and everything
 * they should not have to see. An absolute path can still be read in the
 * detail, which keeps the untouched arguments.
 */
function basename(value: string): string {
  const parts = value.split(/[\\/]/)
  for (let index = parts.length - 1; index >= 0; index -= 1) {
    const part = parts[index].trim()
    if (part) return part
  }
  return ''
}

/** The first line, cut to the width one row allows. Never returns a newline. */
function oneLine(value: string): string {
  return value.split(/\r?\n/, 1)[0].trim().slice(0, TARGET_LIMIT)
}

/** A field that can be shown as text; booleans, objects and arrays cannot. */
function fieldText(value: unknown): string {
  if (typeof value === 'string') return value
  if (typeof value === 'number' && Number.isFinite(value)) return String(value)
  return ''
}

/**
 * The arguments as an object, or `null`.
 *
 * Only a JSON object offers named fields. A plain command line and a partial
 * JSON prefix (arguments stream in) are both "not an object" and are handled by
 * the caller, which never dumps the text it was given.
 */
function argumentRecord(text: string): Record<string, unknown> | null {
  if (!text.startsWith('{')) return null
  try {
    const parsed: unknown = JSON.parse(text)
    if (parsed === null || typeof parsed !== 'object' || Array.isArray(parsed)) return null
    return parsed as Record<string, unknown>
  } catch {
    return null
  }
}

/**
 * What a call acted on, in the width of one step row.
 *
 * Read from the argument structure, never from the rendered sentence: a path
 * shows as its file name, a command as its first line, and anything else as
 * the first field that can be read at all. Returns an empty string when there
 * is nothing trustworthy to show, so the caller can fall back to the tool's
 * name instead of printing a JSON blob, an environment dump or a whole line of
 * private directories.
 */
export function toolTarget(tool: LiveTool): string {
  const raw = typeof tool.args === 'string' ? tool.args.trim() : ''
  if (!raw) return ''
  const record = argumentRecord(raw)
  // Plain arguments (`ls -la`, `src/main.tsx`) are already the target; a JSON
  // prefix that cannot be parsed is not, and showing half of it would be noise.
  if (!record) return raw.startsWith('{') || raw.startsWith('[') ? '' : oneLine(raw)
  for (const key of TARGET_PATH_KEYS) {
    const value = fieldText(record[key]).trim()
    if (value) return basename(value)
  }
  for (const [key, value] of Object.entries(record)) {
    if ((TARGET_PATH_KEYS as readonly string[]).includes(key)) continue
    const text = fieldText(value).trim()
    if (text) return oneLine(text)
  }
  return ''
}

/**
 * Tools that may share a live row.
 *
 * A running turn folds whatever consecutive calls are ordinary. A failure is
 * not ordinary: it has to be readable without opening a parent row. Neither is
 * a call that returned pictures, because the pictures are the answer itself.
 */
function joinsLiveBatch(part: TurnPart): part is Extract<TurnPart, { kind: 'tool' }> {
  return part.kind === 'tool' && part.tool.ok !== false && !hasImages(part.tool)
}

/**
 * What a settled row may absorb: the displayable reasoning around a call and
 * the calls that actually finished.
 *
 * Unknown and failed results stay out for the same reason they do while live,
 * and an image stays out so its card is never one click away behind a summary.
 */
function joinsSummary(part: TurnPart): part is ProcessPart {
  if (part.kind === 'thinking') return true
  // A failed call belongs to the same history row as the calls around it: the
  // summary counts it in the total and names how many failed. Only a call with
  // no result yet (unknown) or an image result stays outside.
  return part.kind === 'tool' && part.tool.ok !== null && !hasImages(part.tool)
}

/**
 * Give a settled group the failure that ended it.
 *
 * A failure is drawn as its own row, so it is never a member of the summary
 * next to it. Its numbers still belong to that group: without them the row
 * says "ran 2 commands" while the card underneath says the third one failed.
 *
 * Only the group that was closed by the call is told, and only when it holds a
 * call of its own, so a lone reasoning row never turns into a command count. A
 * live turn is left alone: it peels a failure without reporting it there.
 */
function attachPeeled(
  nodes: readonly DisplayNode[],
  phase: ActivityPhase,
): readonly DisplayNode[] {
  if (phase === 'live') return nodes
  const result: DisplayNode[] = [...nodes]
  nodes.forEach((node, index) => {
    if (node.kind !== 'original' || node.part.kind !== 'tool') return
    const status = toolStatus(node.part.tool, phase)
    if (status !== 'failed' && status !== 'unknown') return
    const before = nodes[index - 1]
    if (!before || before.kind !== 'summary') return
    if (!before.members.some((member) => member.kind === 'tool' && member.tool.ok === true)) return
    result[index - 1] = { ...before, peeled: [...(before.peeled ?? []), node.part] }
  })
  return result
}

/**
 * Project one turn's parts for one phase.
 *
 * Callers pass `unverified` whenever they cannot vouch for the turn's state;
 * the rows are then handed back untouched, in order, which is also the shape
 * the other phases fall back to for every part they cannot fold.
 *
 * The returned `key` is the first member's original `part.key` (a `runId:seq`
 * identity). Array indices, tool names, arguments, outputs and counts are never
 * keys: two calls to the same tool must stay two rows.
 */
export function projectActivity(
  parts: readonly TurnPart[],
  phase: ActivityPhase,
): readonly DisplayNode[] {
  if (phase === 'unverified') {
    return parts.map((part): DisplayNode => ({ kind: 'original', part }))
  }
  const kind = phase === 'live' ? 'batch' : 'summary'
  const folds = phase === 'live' ? joinsLiveBatch : joinsSummary
  const nodes: DisplayNode[] = []
  let buffer: ProcessPart[] = []
  // A boundary flushes first so the buffer closes where the boundary starts.
  // Anything that is not folded is therefore its own row at its own position,
  // and the parts after it begin a new group.
  const flush = () => {
    if (buffer.length === 0) return
    nodes.push({ kind, key: buffer[0].key, members: buffer })
    buffer = []
  }
  for (const part of parts) {
    if (folds(part)) {
      buffer.push(part)
      continue
    }
    flush()
    nodes.push({ kind: 'original', part })
  }
  flush()
  return attachPeeled(nodes, phase)
}
