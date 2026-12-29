// Keeps the Anvi stream pinned to its newest content while the reader is at
// the tail. Modelled on the ordinary Agent thread in `ChatPage`: content and
// layout growth are observed through a ResizeObserver/rAF settle step, our own
// scroll writes are marked so their scroll events cannot be mistaken for a
// reader leaving the bottom, and a reader scroll-up stops the follow until
// they return or press "jump to latest".

import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type PointerEvent as ReactPointerEvent,
  type RefObject,
  type TouchEvent as ReactTouchEvent,
  type UIEvent as ReactUIEvent,
  type WheelEvent as ReactWheelEvent,
} from 'react'
import {
  bottomOffset,
  isAtBottom,
  isNearBottom,
  isOurScroll,
  shouldShowJump,
  streamScrollIntent,
  SUPERBOT_FOLLOW_THRESHOLD,
} from './streamScroll'

export interface UseStreamFollowScrollOptions {
  streamRef: RefObject<HTMLDivElement | null>
  innerRef: RefObject<HTMLDivElement | null>
  enabled: boolean
  /** Visible content/layout identity; a change is another chance to keep the tail pinned. */
  contentKey: string
  /** Identity that changes whenever the rendered timeline changes (content growth). */
  revision: unknown
}

export function useStreamFollowScroll({
  streamRef,
  innerRef,
  enabled,
  contentKey,
  revision,
}: UseStreamFollowScrollOptions) {
  const [showJump, setShowJump] = useState(false)
  const followRef = useRef(true)
  const expectedScrollRef = useRef<number | null>(null)
  const lastScrollTopRef = useRef(0)
  const lastReaderGestureRef = useRef(0)
  const touchAtRef = useRef<number | null>(null)
  const enabledRef = useRef(enabled)
  enabledRef.current = enabled

  /** Write our own scroll position and remember the value so its event is ours. */
  const writeOwnScroll = useCallback((node: HTMLElement, value: number) => {
    expectedScrollRef.current = value
    lastScrollTopRef.current = value
    node.scrollTop = value
  }, [])

  const pinToBottom = useCallback(() => {
    const node = streamRef.current
    if (!node || !enabledRef.current || !followRef.current) return
    const bottom = bottomOffset(node)
    if (Math.abs(node.scrollTop - bottom) > 1) writeOwnScroll(node, bottom)
    setShowJump(false)
  }, [streamRef, writeOwnScroll])

  const syncJump = useCallback(() => {
    const node = streamRef.current
    if (!node || !enabledRef.current) {
      setShowJump(false)
      return
    }
    setShowJump(shouldShowJump(node, followRef.current))
  }, [streamRef])

  // Every committed content or layout change: keep a follower on the tail and
  // refresh the jump chip for a reader who scrolled away. A disabled page
  // always starts at its welcome explanation, never at old content's tail.
  useLayoutEffect(() => {
    const node = streamRef.current
    if (!node) return
    if (!enabled) {
      followRef.current = true
      expectedScrollRef.current = null
      if (node.scrollTop !== 0) writeOwnScroll(node, 0)
      lastScrollTopRef.current = 0
      setShowJump(false)
      return
    }
    if (followRef.current) {
      pinToBottom()
    } else {
      syncJump()
    }
  }, [enabled, contentKey, revision, pinToBottom, syncJump, writeOwnScroll, streamRef])

  // Content that lays out after React commits (images, expanded details, the
  // browser pane or sidebar resizing the column, a window resize) changes the
  // stream or its inner content without necessarily changing props. Follow it
  // on the next frame while following; otherwise just refresh the chip.
  useEffect(() => {
    if (!enabled) return
    const stream = streamRef.current
    if (!stream || typeof ResizeObserver !== 'function') return
    let frame: number | null = null
    const run = () => {
      frame = null
      const node = streamRef.current
      if (!node || !enabledRef.current) return
      if (followRef.current) pinToBottom()
      else syncJump()
    }
    const settle = () => {
      if (frame !== null) return
      if (typeof window.requestAnimationFrame === 'function') {
        frame = window.requestAnimationFrame(run)
      } else {
        run()
      }
    }
    const observer = new ResizeObserver(settle)
    observer.observe(stream)
    const inner = innerRef.current ?? stream.querySelector<HTMLElement>('.sb-stream-inner')
    if (inner) observer.observe(inner)
    return () => {
      observer.disconnect()
      if (frame !== null && typeof window.cancelAnimationFrame === 'function') {
        window.cancelAnimationFrame(frame)
      }
    }
  }, [enabled, innerRef, pinToBottom, streamRef, syncJump])

  const markReaderGesture = useCallback(() => {
    lastReaderGestureRef.current = Date.now()
    expectedScrollRef.current = null
  }, [])

  const onScroll = useCallback(
    (event?: ReactUIEvent<HTMLDivElement>) => {
      const node = streamRef.current ?? event?.currentTarget ?? null
      if (!node) return
      const top = node.scrollTop
      const previousTop = lastScrollTopRef.current
      lastScrollTopRef.current = top
      if (!enabledRef.current) {
        expectedScrollRef.current = null
        setShowJump(false)
        return
      }
      const now = Date.now()
      const readerGesture =
        lastReaderGestureRef.current > 0 && now - lastReaderGestureRef.current < 1200
      const intent = streamScrollIntent({
        ours: isOurScroll(node, expectedScrollRef.current),
        previousTop,
        top,
        nearBottom: isNearBottom(node, SUPERBOT_FOLLOW_THRESHOLD),
        atBottom: isAtBottom(node),
        follow: followRef.current,
        readerGesture,
      })
      expectedScrollRef.current = null
      if (intent.ours) {
        setShowJump(shouldShowJump(node, followRef.current))
        return
      }
      if (intent.nextFollow !== null) followRef.current = intent.nextFollow
      setShowJump(shouldShowJump(node, followRef.current))
    },
    [streamRef],
  )

  const onWheel = useCallback(
    (event: ReactWheelEvent<HTMLDivElement>) => {
      if (event.deltaY === 0) return
      const node = streamRef.current ?? event.currentTarget
      if (!node || !enabledRef.current) return
      markReaderGesture()
      if (event.deltaY < 0) {
        followRef.current = false
      } else if (isNearBottom(node, SUPERBOT_FOLLOW_THRESHOLD)) {
        followRef.current = true
      }
      setShowJump(shouldShowJump(node, followRef.current))
    },
    [markReaderGesture, streamRef],
  )

  const onTouchStart = useCallback(
    (event: ReactTouchEvent<HTMLDivElement>) => {
      touchAtRef.current = event.touches[0]?.clientY ?? null
      if (enabledRef.current) markReaderGesture()
    },
    [markReaderGesture],
  )

  const onTouchMove = useCallback(
    (event: ReactTouchEvent<HTMLDivElement>) => {
      const next = event.touches[0]?.clientY
      if (next === undefined || touchAtRef.current === null) return
      const node = streamRef.current ?? event.currentTarget
      if (!node || !enabledRef.current) return
      markReaderGesture()
      if (next > touchAtRef.current) {
        followRef.current = false
      } else if (isNearBottom(node, SUPERBOT_FOLLOW_THRESHOLD)) {
        followRef.current = true
      }
      touchAtRef.current = next
      setShowJump(shouldShowJump(node, followRef.current))
    },
    [markReaderGesture, streamRef],
  )

  const onPointerDown = useCallback(
    (event: ReactPointerEvent<HTMLDivElement>) => {
      if (event.target !== event.currentTarget || !enabledRef.current) return
      markReaderGesture()
    },
    [markReaderGesture],
  )

  /** Return to the live tail and resume following it. */
  const jumpToLatest = useCallback(() => {
    const node = streamRef.current
    if (!node || !enabledRef.current) return
    followRef.current = true
    lastReaderGestureRef.current = 0
    expectedScrollRef.current = null
    writeOwnScroll(node, bottomOffset(node))
    setShowJump(false)
  }, [streamRef, writeOwnScroll])

  return {
    showJump,
    onScroll,
    onWheel,
    onTouchStart,
    onTouchMove,
    onPointerDown,
    jumpToLatest,
  }
}
