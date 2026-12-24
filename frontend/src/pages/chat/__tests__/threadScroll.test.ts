import { describe, expect, it } from 'vitest'
import {
  anchorPosition,
  anchorTarget,
  bottomOffset,
  userPinKey,
  captureAnchor,
  distanceFromBottom,
  FOLLOW_THRESHOLD,
  isNearBottom,
  isOurScroll,
  restoreAnchor,
  scrollIntent,
  tailHeightFor,
  topOffsetFor,
} from '../threadScroll'

/** jsdom has no layout: give the scroller the geometry the helpers expect. */
function scroller(scrollTop: number, height: number, content: number) {
  const node = {
    scrollTop,
    clientHeight: height,
    scrollHeight: content,
    getBoundingClientRect: () => ({ top: 100 }),
  } as unknown as HTMLElement
  return node
}

function child(top: number) {
  return {
    getBoundingClientRect: () => ({ top }),
  } as unknown as HTMLElement
}

describe('thread follow arithmetic', () => {
  it('measures the distance from the bottom and clamps at zero', () => {
    const node = scroller(60, 100, 200)
    expect(bottomOffset(node)).toBe(100)
    expect(distanceFromBottom(node)).toBe(40)
    expect(distanceFromBottom(scroller(500, 100, 200))).toBe(0)
  })

  it('treats only the last few pixels as still following', () => {
    expect(isNearBottom(scroller(60, 100, 200))).toBe(true)
    expect(isNearBottom(scroller(50, 100, 200))).toBe(false)
    expect(isNearBottom(scroller(100 - FOLLOW_THRESHOLD, 100, 200))).toBe(true)
  })

  it('aligns a child to the top, clamped to the reachable range', () => {
    const node = scroller(0, 100, 500)
    expect(topOffsetFor(node, child(260))).toBe(160)
    // A child already above the viewport cannot be scrolled further up.
    expect(topOffsetFor(node, child(40))).toBe(0)
    // Nor past the end of the document.
    expect(topOffsetFor(scroller(0, 100, 500), child(900))).toBe(400)
  })

  it('tells our own scroll writes from the reader touching the wheel', () => {
    const node = scroller(160, 100, 500)
    expect(isOurScroll(node, 160)).toBe(true)
    expect(isOurScroll(node, 161)).toBe(true)
    expect(isOurScroll(node, 120)).toBe(false)
    expect(isOurScroll(node, null)).toBe(false)
  })

  it('sizes the tail so following the bottom pins the question at the top', () => {
    // The question sits 200px into the content but only 100px is reachable in
    // a 600px viewport; the tail must add the missing 100px.
    expect(tailHeightFor(200, 700, 600, 0)).toBe(100)
    // Recomputing on the next render leaves the tail unchanged (converged).
    expect(tailHeightFor(200, 800, 600, 100)).toBe(100)
    // When the answer is already taller than the screen, no tail is needed.
    expect(tailHeightFor(200, 1200, 600, 0)).toBe(0)
    // A shrinking requirement shrinks the tail back down, never below zero.
    expect(tailHeightFor(200, 900, 600, 100)).toBe(0)
  })
})

/** A scroller with rows whose viewport positions depend on `scrollTop`. */
function anchoredScroller(scrollTop: number, rows: { id: string; top: number; bottom: number }[]) {
  // Backed by a field, so a restore write is visible to the next measurement —
  // the same feedback loop a real scroller has.
  const state = { scrollTop }
  const node = {
    clientHeight: 100,
    scrollHeight: 900,
    get scrollTop() {
      return state.scrollTop
    },
    set scrollTop(value: number) {
      state.scrollTop = value
    },
    getBoundingClientRect: () => ({ top: 50 }),
    querySelectorAll: () =>
      rows.map((row) => ({
        dataset: { anchor: row.id },
        getBoundingClientRect: () => ({
          top: 50 + row.top - state.scrollTop,
          bottom: 50 + row.bottom - state.scrollTop,
        }),
      })) as unknown as NodeListOf<HTMLElement>,
  } as unknown as HTMLElement
  return node
}

describe('reading position anchors', () => {
  it('anchors on the first row still visible, including one that starts above the fold', () => {
    const node = anchoredScroller(300, [
      { id: 'm1', top: 0, bottom: 200 }, // entirely above: bottom is -100
      { id: 'm2', top: 200, bottom: 400 }, // starts above, still visible
      { id: 'm3', top: 400, bottom: 600 },
    ])
    expect(captureAnchor(node)).toEqual({ id: 'm2', offset: -100 })
  })

  it('returns null when there is nothing to anchor on', () => {
    expect(captureAnchor(null)).toBeNull()
    expect(captureAnchor(anchoredScroller(0, []))).toBeNull()
  })

  it('restores the row under the same offset after the content re-wraps', () => {
    // Same row, 40px lower because the column got narrower.
    const node = anchoredScroller(300, [
      { id: 'm1', top: 0, bottom: 240 },
      { id: 'm2', top: 240, bottom: 480 },
      { id: 'm3', top: 480, bottom: 720 },
    ])
    expect(restoreAnchor(node, { id: 'm2', offset: -100 })).toBe(true)
    expect(node.scrollTop).toBe(340)
    // ...and the measurement now reports the same relative place.
    expect(captureAnchor(node)).toEqual({ id: 'm2', offset: -100 })
  })

  it('clamps to the reachable range and refuses an id that is not on screen', () => {
    const node = anchoredScroller(0, [{ id: 'm1', top: 100, bottom: 300 }])
    // An offset that would put the row far above the viewport clamps at the top.
    expect(restoreAnchor(node, { id: 'm1', offset: 5000 })).toBe(true)
    expect(node.scrollTop).toBe(0)
    expect(restoreAnchor(node, { id: 'gone', offset: 0 })).toBe(false)
    expect(restoreAnchor(node, null)).toBe(false)
  })

  it('does not anchor on a row that is entirely below the viewport', () => {
    // The viewport is in an unanchored gap (compaction card / worker report).
    // The next message row sits far below; anchoring on it would let a layout
    // change there move the reader to another region.
    const node = anchoredScroller(80, [
      { id: 'm1', top: 0, bottom: 50 }, // above the viewport
      { id: 'm2', top: 500, bottom: 700 }, // entirely below the 100px viewport
    ])
    expect(captureAnchor(node)).toBeNull()
  })

  it('measures layout movement separately from the reader scroll distance', () => {
    const anchor = { id: 'm2', offset: -100 }
    // Same row layout, reader moved 120px down from where the anchor was
    // captured: the absolute anchor position is still 300, so the layout delta
    // is zero and must not drag the reader back.
    const sameLayout = anchoredScroller(420, [
      { id: 'm1', top: 0, bottom: 200 },
      { id: 'm2', top: 200, bottom: 400 },
    ])
    expect(anchorPosition(sameLayout, anchor)).toBe(300)
    expect(anchorTarget(sameLayout, anchor)).toBe(300)
    // Content above the row grew 40px: only that 40px is layout movement.
    const movedLayout = anchoredScroller(420, [
      { id: 'm1', top: 0, bottom: 240 },
      { id: 'm2', top: 240, bottom: 440 },
    ])
    const position = anchorPosition(movedLayout, anchor)
    expect(position).toBe(340)
    expect(position! - 300).toBe(40)
    expect(420 + (position! - 300)).toBe(460)
  })
})

describe('the send-lift key', () => {
  it('treats an optimistic prompt and its settled copy as the same user turn', () => {
    const pending = userPinKey([
      { role: 'user', text: 'old question' },
      { role: 'assistant', text: 'old answer' },
      { role: 'user', text: 'new question' },
    ])
    const settled = userPinKey([
      { role: 'user', text: 'old question' },
      { role: 'assistant', text: 'old answer' },
      { role: 'user', text: 'new question' },
      { role: 'assistant', text: 'new answer' },
    ])
    expect(settled).toBe(pending)
    expect(
      userPinKey([
        { role: 'user', text: 'old question' },
        { role: 'assistant', text: 'old answer' },
        { role: 'user', text: 'new question' },
        { role: 'assistant', text: 'new answer' },
        { role: 'user', text: 'new question' },
      ]),
    ).not.toBe(settled)
  })
})

describe('reader scroll intent', () => {
  const base = {
    ours: false,
    previousTop: 900,
    top: 900,
    nearBottom: false,
    follow: true,
    duringLift: false,
    duringIgnore: false,
    readerGesture: false,
    scrollbarDrag: false,
  }

  it('treats our own scroll writes as ours without changing follow', () => {
    expect(scrollIntent({ ...base, ours: true, previousTop: 900, top: 500 })).toEqual({
      ours: true,
      nextFollow: null,
    })
  })

  it('never lets an upward scroll be mistaken for the send lift or ignore tail', () => {
    // Even inside the early/lift window, a scrollTop decrease is the reader
    // taking the wheel back: settle/follow must not pull them to the bottom.
    expect(
      scrollIntent({
        ...base,
        previousTop: 900,
        top: 760,
        duringLift: true,
        duringIgnore: true,
      }),
    ).toEqual({ ours: false, nextFollow: false })
    expect(
      scrollIntent({
        ...base,
        previousTop: 900,
        top: 880,
        nearBottom: true,
        duringLift: true,
      }).nextFollow,
    ).toBe(false)
  })

  it('keeps follow through our downward lift tail but honors a reader gesture', () => {
    expect(
      scrollIntent({
        ...base,
        previousTop: 900,
        top: 960,
        duringLift: true,
      }),
    ).toEqual({ ours: false, nextFollow: null })
    // A wheel/touch began the downward move: it is reader-controlled.
    expect(
      scrollIntent({
        ...base,
        previousTop: 900,
        top: 960,
        duringLift: true,
        readerGesture: true,
      }),
    ).toEqual({ ours: false, nextFollow: false })
  })

  it('uses the near-bottom state for a scrollbar drag and normal scrolling', () => {
    expect(
      scrollIntent({ ...base, previousTop: 900, top: 940, scrollbarDrag: true }).nextFollow,
    ).toBe(false)
    expect(
      scrollIntent({ ...base, previousTop: 900, top: 1900, nearBottom: true }).nextFollow,
    ).toBe(true)
  })
})
