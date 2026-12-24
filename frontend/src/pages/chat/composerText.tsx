import { memo, useMemo, type ReactNode } from 'react'

/**
 * A skill the composer draft mentions inline. The draft keeps it as plain
 * `@name` text so the textarea's caret, selection and IME all keep working;
 * the mirror layer only paints a block behind those characters.
 */
export type SkillRange = {
  name: string
  path: string
  /** Index of the `@`, not of the name. */
  start: number
  /** Index just past the last character of the name. */
  end: number
}

/**
 * Control characters that WebKit/macOS input sometimes injects while moving the
 * caret (for example U+001D from a synthetic key event). U+001D has no glyph,
 * so it paints as a tofu box and gets stored in drafts. Strip C0/C1 controls
 * while keeping ordinary text, Chinese, emoji, tab and newline.
 */
const CONTROL_CHARS = /[\u0000-\u0008\u000B\u000C\u000E-\u001F\u007F-\u009F]/g

export function isComposerControlChar(code: number): boolean {
  return (
    (code >= 0x00 && code <= 0x08) ||
    code === 0x0b ||
    code === 0x0c ||
    (code >= 0x0e && code <= 0x1f) ||
    (code >= 0x7f && code <= 0x9f)
  )
}

/** Remove non-printable control characters from a composer draft. */
export function sanitizeComposerText(text: string): string {
  return text.replace(CONTROL_CHARS, '')
}

/**
 * Sanitize an edit while carrying the caret/selection through. Each removed
 * character before a caret index shifts that index left by one; callers use
 * the adjusted start with the existing caret restore effect so a cleaned edit
 * keeps the caret where the reader was typing instead of jumping to the end.
 */
export function sanitizeComposerEdit(
  value: string,
  selectionStart: number | null,
  selectionEnd: number | null,
): { value: string; start: number; end: number; changed: boolean } {
  const clean = sanitizeComposerText(value)
  if (clean === value) {
    const start = selectionStart ?? value.length
    const end = selectionEnd ?? start
    return { value, start, end, changed: false }
  }
  const adjust = (index: number | null): number => {
    if (index === null || !Number.isFinite(index)) return clean.length
    const clamped = Math.max(0, Math.min(value.length, index))
    let removed = 0
    for (let cursor = 0; cursor < clamped; cursor += 1) {
      if (isComposerControlChar(value.charCodeAt(cursor))) removed += 1
    }
    return Math.max(0, Math.min(clean.length, clamped - removed))
  }
  const start = adjust(selectionStart)
  const end = selectionEnd === null ? start : adjust(selectionEnd)
  return {
    value: clean,
    start: Math.min(start, end),
    end: Math.max(start, end),
    changed: true,
  }
}

const RANGE_CACHE_LIMIT = 8
/**
 * The same draft is scanned by the mirror, the sizer, the edit guard and the
 * Backspace handler. Keyed by the path resolver (stable for a skill catalog),
 * caching the last few texts keeps those callers from re-running the regex on
 * every keystroke and lets the two painted layers share one scan.
 */
const rangeCache = new WeakMap<
  (name: string) => string | undefined,
  Map<string, SkillRange[]>
>()

/** Every `@name` that resolves to a real skill, with its character span. */
export function skillRanges(text: string, pathOf: (name: string) => string | undefined): SkillRange[] {
  let cache = rangeCache.get(pathOf)
  if (!cache) {
    cache = new Map()
    rangeCache.set(pathOf, cache)
  }
  const cached = cache.get(text)
  if (cached) {
    cache.delete(text)
    cache.set(text, cached)
    return cached
  }
  const ranges: SkillRange[] = []
  // Punctuation ends a name: `@code-review,` still points at the skill.
  const pattern = /(^|\s)@([^\s@，。；：！？、,.;:!?]+)/g
  let match: RegExpExecArray | null = pattern.exec(text)
  while (match !== null) {
    const name = match[2]
    const path = pathOf(name)
    if (path) {
      const start = match.index + match[1].length
      ranges.push({ name, path, start, end: start + name.length + 1 })
    }
    match = pattern.exec(text)
  }
  cache.set(text, ranges)
  if (cache.size > RANGE_CACHE_LIMIT) {
    const oldest = cache.keys().next().value
    if (oldest !== undefined) cache.delete(oldest)
  }
  return ranges
}

const EMPTY_ALIASES: string[] = []

/**
 * The mirror layer paints only the skill blocks: its own text is transparent
 * and the real characters stay in the textarea above. Because the block adds
 * no padding, border or margin, both layers wrap at exactly the same place.
 *
 * Memoised because the composer renders it twice (mirror + sizer) and local
 * composer state (the picker rows, attachment drawer) re-renders without the
 * draft changing. When both layers do update for a new text they share the
 * cached skill scan.
 */
export const InlineDraft = memo(function InlineDraft({
  text,
  pathOf,
  attachmentAliases = EMPTY_ALIASES,
  ranges,
}: {
  text: string
  pathOf: (name: string) => string | undefined
  /** Display tokens (`[图片1]`, `[文件1]`) painted like the skill chips. */
  attachmentAliases?: string[]
  /** Pre-computed skill spans, shared by the mirror and sizer layers. */
  ranges?: SkillRange[]
}) {
  const content = useMemo(() => {
    if (!text) return null
    type Block =
      | { kind: 'skill'; start: number; end: number; label: string }
      | { kind: 'attachment'; start: number; end: number; label: string }
    const blocks: Block[] = (ranges ?? skillRanges(text, pathOf)).map((range) => ({
      kind: 'skill' as const,
      start: range.start,
      end: range.end,
      label: range.name,
    }))
    for (const alias of attachmentAliases) {
      if (!alias) continue
      let at = text.indexOf(alias)
      while (at >= 0) {
        blocks.push({ kind: 'attachment', start: at, end: at + alias.length, label: alias })
        at = text.indexOf(alias, at + alias.length)
      }
    }
    blocks.sort((left, right) => left.start - right.start)
    const nodes: ReactNode[] = []
    let cursor = 0
    for (const block of blocks) {
      if (block.start < cursor) continue
      if (block.start > cursor) nodes.push(text.slice(cursor, block.start))
      nodes.push(
        block.kind === 'skill' ? (
          <span
            key={`skill-${block.label}-${block.start}`}
            className="chat-inline-skill"
            data-skill={block.label}
          >
            {text.slice(block.start, block.end)}
          </span>
        ) : (
          <span
            key={`attachment-${block.label}-${block.start}`}
            className="chat-inline-attachment"
            data-attachment={block.label}
          >
            {text.slice(block.start, block.end)}
          </span>
        ),
      )
      cursor = block.end
    }
    if (cursor < text.length) nodes.push(text.slice(cursor))
    // A trailing zero-width space keeps the last line's height when the draft
    // ends with a newline, exactly like the textarea does.
    nodes.push('\u200b')
    return <>{nodes}</>
  }, [text, pathOf, attachmentAliases, ranges])
  if (!text) return <span>{'\u200b'}</span>
  return content
})

/**
 * Replace the token that opened the picker (`@query` or `/query`) with the
 * chosen skill and report where the caret belongs afterwards.
 */
export function insertSkill(
  text: string,
  name: string,
  trigger: 'at' | 'slash',
): { value: string; caret: number } {
  const token = trigger === 'slash' ? /\/[^\s]*$/ : /@[^\s]*$/
  const match = token.exec(text)
  const insertAt = match ? match.index : text.length
  const prefix = match ? text.slice(0, insertAt) : `${text}${text && !text.endsWith(' ') ? ' ' : ''}`
  const suffix = match ? text.slice(insertAt + match[0].length) : ''
  const value = `${prefix}@${name} ${suffix}`
  return { value, caret: prefix.length + name.length + 2 }
}

/**
 * The skill a Backspace (or Delete) at `caret` should remove as one block.
 *
 * A pick always leaves one space after the chip so the next word does not glue
 * itself to the name; Backspace from there takes the chip *and* that separator,
 * otherwise removing a block would need two presses.
 */
export function skillAtCaret(
  text: string,
  ranges: SkillRange[],
  caret: number,
  direction: 'back' | 'forward',
): SkillRange | undefined {
  if (direction === 'back') {
    const hit = ranges.find((range) => {
      const end = text[range.end] === ' ' ? range.end + 1 : range.end
      return caret > range.start && caret <= end
    })
    if (!hit) return undefined
    // Return the span including that separator so cutting it leaves no gap.
    return text[hit.end] === ' ' ? { ...hit, end: hit.end + 1 } : hit
  }
  return ranges.find((range) => caret >= range.start && caret < range.end)
}

/** Cut a whole block out of the draft, leaving the caret where it began. */
export function withoutRange(text: string, range: SkillRange): { value: string; caret: number } {
  return { value: text.slice(0, range.start) + text.slice(range.end), caret: range.start }
}

/**
 * Where an edit first differs from the previous draft, when that difference
 * lands inside a skill block. A chip must not be renameable: typing, pasting
 * or dragging into the middle of `@name` would silently point the turn at a
 * different skill (or at none at all), so the composer refuses those edits.
 */
export function chipEditPosition(
  before: string,
  after: string,
  ranges: SkillRange[],
): number | null {
  let index = 0
  while (index < before.length && index < after.length && before[index] === after[index]) index += 1
  return ranges.some((range) => index >= range.start && index < range.end) ? index : null
}
