// Follow-scroll arithmetic for the Anvi timeline, aligned with the ordinary
// Agent thread (`pages/chat/threadScroll.ts`): the stream follows new content
// while the reader is at the tail, stops on an upward reader scroll, and
// re-arms when they return to the bottom or press "jump to latest".

import {
  bottomOffset,
  distanceFromBottom,
  isNearBottom,
  isOurScroll,
} from '../chat/threadScroll'

export { bottomOffset, distanceFromBottom, isNearBottom, isOurScroll }

/** A reader within this many pixels of the bottom is still following. */
export const SUPERBOT_FOLLOW_THRESHOLD = 80

/** Distance from the tail at which a layout clamp is indistinguishable from it. */
const AT_BOTTOM_EPSILON = 2

export function isAtBottom(node: HTMLElement): boolean {
  return distanceFromBottom(node) <= AT_BOTTOM_EPSILON
}

/** The jump chip appears once the reader has left the tail, if the stream can scroll. */
export function shouldShowJump(
  node: HTMLElement,
  following: boolean,
  threshold = SUPERBOT_FOLLOW_THRESHOLD,
): boolean {
  if (following) return false
  return node.scrollHeight > node.clientHeight + threshold
}

export interface StreamScrollIntentInput {
  ours: boolean
  previousTop: number
  top: number
  nearBottom: boolean
  atBottom: boolean
  follow: boolean
  readerGesture: boolean
}

export interface StreamScrollIntent {
  ours: boolean
  nextFollow: boolean | null
}

/**
 * What one stream scroll event means for following. `nextFollow === null`
 * leaves the answer to the caller (our own write never changes follow state).
 *
 * A reader scroll upward always stops following. The one exception is a
 * browser clamp from shrinking content while the stream is still pinned to
 * the bottom: with no reader gesture behind it, that must not look like the
 * reader scrolled away.
 */
export function streamScrollIntent(input: StreamScrollIntentInput): StreamScrollIntent {
  if (input.ours) return { ours: true, nextFollow: null }
  if (input.top < input.previousTop - 2) {
    if (input.follow && input.atBottom && !input.readerGesture) {
      return { ours: false, nextFollow: true }
    }
    return { ours: false, nextFollow: false }
  }
  // A scroll event without movement while following (a stale or layout-driven
  // event) must not stop the follow merely because height grew meanwhile.
  if (input.top === input.previousTop && input.follow && !input.readerGesture) {
    return { ours: false, nextFollow: true }
  }
  return { ours: false, nextFollow: input.nearBottom }
}
