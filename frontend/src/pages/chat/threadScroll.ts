/**
 * The thread follows a new answer until the reader takes the wheel back.
 *
 * These are the small, testable pieces behind that rule. Keeping them out of
 * the component matters: jsdom has no layout, so the component's effects can
 * only be trusted if the arithmetic they do has been checked on its own.
 */

/** A reader within this many pixels of the bottom is still following. */
export const FOLLOW_THRESHOLD = 40

/**
 * Identity of the newest user message for the "send lifts the question to the
 * top" animation.
 *
 * The optimistic row and its stored replacement have different ids and the
 * completed transcript has one more message (the answer), so keying on either
 * of those made a finished turn look like a fresh send and lifted the page
 * back to the old question. What makes a send new is one more user turn, and
 * what it says; completion leaves both unchanged.
 */
export function userPinKey(messages: readonly { role: string; text: string }[]): string {
  let count = 0
  let last = ''
  for (const message of messages) {
    if (message.role !== 'user') continue
    count += 1
    last = message.text
  }
  return count === 0 ? '' : `${count}:${last}`
}

export function bottomOffset(node: HTMLElement): number {
  return Math.max(0, node.scrollHeight - node.clientHeight)
}

export function distanceFromBottom(node: HTMLElement): number {
  return Math.max(0, node.scrollHeight - node.clientHeight - node.scrollTop)
}

export function isNearBottom(node: HTMLElement, threshold = FOLLOW_THRESHOLD): boolean {
  return distanceFromBottom(node) <= threshold
}

/**
 * Where to put the scroller so `child` starts at the top of the viewport.
 * Clamped because a child near the end cannot be moved higher than the bottom.
 */
export function topOffsetFor(node: HTMLElement, child: HTMLElement): number {
  const view = node.getBoundingClientRect()
  const box = child.getBoundingClientRect()
  return Math.max(0, Math.min(bottomOffset(node), node.scrollTop + box.top - view.top))
}

/**
 * A scroll event is either ours (we just wrote `scrollTop`) or the reader's.
 * Comparing against the write we made is more reliable than a timer: a slow
 * webview can deliver our event after the timeout has already expired.
 */
export function isOurScroll(node: HTMLElement, expected: number | null): boolean {
  return expected !== null && Math.abs(node.scrollTop - expected) <= 2
}

/**
 * Height the invisible tail must have so the furthest reachable scroll lands
 * the newest question at the top of the viewport.
 *
 * A freshly sent message has almost nothing under it: the scroller runs out of
 * content and clamps, so the question cannot reach the top. `targetTop` is the
 * scroll position that would put it there; `scrollHeight - clientHeight` is the
 * furthest we can currently go. Adding their difference to the tail makes the
 * two agree. The value is scroll-position independent, so recomputing it every
 * render converges in one step and never fights the reader's own scrolling.
 */
export function tailHeightFor(
  targetTop: number,
  scrollHeight: number,
  clientHeight: number,
  currentTail: number,
): number {
  const reachable = scrollHeight - clientHeight
  return Math.max(0, currentTail + (targetTop - reachable))
}

/**
 * A place in the transcript, independent of the column's width.
 *
 * `id` is the message the reader is looking at (the `data-anchor` every message
 * row carries) and `offset` is how far its top sits below the scroller's top
 * edge — negative when the row starts above the fold. Scroll pixels alone are
 * not stable: opening the right pane re-wraps the prose and every line below
 * the change moves, which is why the reader used to end up somewhere else.
 */
export interface ScrollAnchor {
  id: string
  offset: number
}

/** Rows the transcript can anchor on. */
export const ANCHOR_SELECTOR = '[data-anchor]'

/**
 * The first row whose bottom is still below the scroller's top edge.
 *
 * That is the message the reader's eye is on, whether it starts inside the
 * viewport or slightly above it (a tall answer). Returns `null` when the
 * transcript has no rows yet.
 */
export function captureAnchor(node: HTMLElement | null): ScrollAnchor | null {
  if (!node) return null
  const top = node.getBoundingClientRect().top
  const viewportBottom = top + node.clientHeight
  for (const row of node.querySelectorAll<HTMLElement>(ANCHOR_SELECTOR)) {
    const id = row.dataset.anchor
    if (!id) continue
    const box = row.getBoundingClientRect()
    if (box.bottom - top <= 0) continue
    // A row that starts entirely below the viewport is not under the reader's
    // eye. When the viewport is sitting in an unanchored block (a compaction
    // card, a worker report, the live turn), anchoring on the next message far
    // below turns any later layout change there into a jump to another region.
    if (node.clientHeight > 0 && box.top >= viewportBottom) return null
    return { id, offset: box.top - top }
  }
  return null
}

/**
 * Scroll position that would put `anchor` back under the same relative offset,
 * before clamping. `null` when that row is no longer on screen.
 *
 * The offset was recorded against the scroll position at capture time, so this
 * value embeds that old scroll position. Use the difference between this value
 * and the scroll position where the anchor was captured to measure **how far
 * the content above the row moved**, then add that delta to the reader's current
 * scroll position. Writing this absolute value directly while the reader is
 * scrolling would drag them back to where the anchor was captured.
 */
function attrValue(value: string): string {
  return value.replace(/\\/g, '\\\\').replace(/"/g, '\\"')
}

/** One row by its anchor id: a direct lookup when the DOM supports it, with
 *  the old full-list scan kept for test doubles that only implement
 *  `querySelectorAll`. Called on every late image/layout tick, so scanning a
 *  thousand-message subtree for one row is exactly what this avoids. */
export function findAnchorRow(node: HTMLElement, id: string): HTMLElement | null {
  if (typeof node.querySelector === 'function') {
    return node.querySelector<HTMLElement>(`[data-anchor="${attrValue(id)}"]`)
  }
  for (const row of node.querySelectorAll<HTMLElement>(ANCHOR_SELECTOR)) {
    if (row.dataset.anchor === id) return row
  }
  return null
}

/** The row's distance below the scroller's top edge, or null when gone. */
export function anchorOffsetFor(node: HTMLElement, id: string): number | null {
  const row = findAnchorRow(node, id)
  if (!row) return null
  return row.getBoundingClientRect().top - node.getBoundingClientRect().top
}

export function anchorPosition(node: HTMLElement | null, anchor: ScrollAnchor | null): number | null {
  if (!node || !anchor) return null
  const row = findAnchorRow(node, anchor.id)
  if (!row) return null
  const top = node.getBoundingClientRect().top
  return node.scrollTop + (row.getBoundingClientRect().top - top) - anchor.offset
}

/** Clamp an anchor position to the scrollable range. */
export function anchorTarget(node: HTMLElement | null, anchor: ScrollAnchor | null): number | null {
  const next = anchorPosition(node, anchor)
  if (next === null) return null
  return Math.max(0, Math.min(bottomOffset(node as HTMLElement), next))
}

/**
 * Put `anchor` back under the same relative offset, clamped to the reachable
 * range. Returns `false` when that row is not on screen (another session, a
 * compacted transcript), so the caller can fall back to its own placement.
 *
 * Prefer `anchorPosition` when a reader may have scrolled since the anchor was
 * captured: this absolute restore is only safe for an immediate layout change
 * the reader could not have scrolled through (e.g. opening the rail).
 */
export function restoreAnchor(node: HTMLElement | null, anchor: ScrollAnchor | null): boolean {
  const target = anchorTarget(node, anchor)
  if (target === null || !node) return false
  node.scrollTop = target
  return true
}

/**
 * What a scroll event means for tail-following.
 *
 * Our own writes (placement, rail restore, follow, lift) match `expected` and
 * only consume that marker. Any other scroll is the reader's unless it is the
 * tail of our lift/placement animation (a downward movement during the short
 * ignore/lift window, with no reader gesture behind it). An upward movement is
 * always reader intent — even inside that window — so a slow webview cannot
 * let settle or follow pull the reader back to the bottom after they scrolled
 * up. `nextFollow === null` means leave the current follow state untouched.
 */
export function scrollIntent(input: {
  ours: boolean
  previousTop: number
  top: number
  nearBottom: boolean
  follow: boolean
  duringLift: boolean
  duringIgnore: boolean
  readerGesture: boolean
  scrollbarDrag: boolean
}): { ours: boolean; nextFollow: boolean | null } {
  if (input.ours) return { ours: true, nextFollow: null }
  if (input.top < input.previousTop - 2) return { ours: false, nextFollow: false }
  if (input.scrollbarDrag) return { ours: false, nextFollow: input.nearBottom }
  if (
    input.follow &&
    (input.duringLift || input.duringIgnore) &&
    !input.readerGesture
  ) {
    return { ours: false, nextFollow: null }
  }
  return { ours: false, nextFollow: input.nearBottom }
}
