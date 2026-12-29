import { describe, expect, it } from 'vitest'
import {
  isAtBottom,
  shouldShowJump,
  streamScrollIntent,
} from '../streamScroll'

/** jsdom has no layout: give the stream the geometry the helpers expect. */
function stream(scrollTop: number, clientHeight: number, scrollHeight: number) {
  return { scrollTop, clientHeight, scrollHeight } as unknown as HTMLElement
}

describe('Anvi stream follow arithmetic', () => {
  it('treats the last pixels as the bottom and leaves short content without a jump chip', () => {
    expect(isAtBottom(stream(598, 400, 1000))).toBe(true)
    expect(isAtBottom(stream(595, 400, 1000))).toBe(false)
    expect(shouldShowJump(stream(0, 600, 620), false)).toBe(false)
    expect(shouldShowJump(stream(1600, 600, 2200), true)).toBe(false)
    expect(shouldShowJump(stream(600, 600, 2200), false)).toBe(true)
    expect(shouldShowJump(stream(2200 - 600, 600, 2200), true)).toBe(false)
  })

  it('never changes follow state for our own scroll write', () => {
    expect(
      streamScrollIntent({
        ours: true,
        previousTop: 1200,
        top: 400,
        nearBottom: false,
        atBottom: false,
        follow: true,
        readerGesture: false,
      }),
    ).toEqual({ ours: true, nextFollow: null })
  })

  it('stops following on an upward reader scroll and re-arms near the bottom', () => {
    expect(
      streamScrollIntent({
        ours: false,
        previousTop: 900,
        top: 800,
        nearBottom: false,
        atBottom: false,
        follow: true,
        readerGesture: true,
      }),
    ).toEqual({ ours: false, nextFollow: false })
    expect(
      streamScrollIntent({
        ours: false,
        previousTop: 900,
        top: 980,
        nearBottom: true,
        atBottom: false,
        follow: false,
        readerGesture: true,
      }),
    ).toEqual({ ours: false, nextFollow: true })
    expect(
      streamScrollIntent({
        ours: false,
        previousTop: 900,
        top: 940,
        nearBottom: false,
        atBottom: false,
        follow: true,
        readerGesture: false,
      }),
    ).toEqual({ ours: false, nextFollow: false })
  })

  it('does not mistake a shrinking-layout clamp at the bottom for the reader leaving', () => {
    // Content shrinks while pinned: the browser clamps scrollTop down to the
    // new bottom. With no reader gesture this must keep following.
    expect(
      streamScrollIntent({
        ours: false,
        previousTop: 1400,
        top: 1100,
        nearBottom: true,
        atBottom: true,
        follow: true,
        readerGesture: false,
      }),
    ).toEqual({ ours: false, nextFollow: true })
    // The same movement with a wheel/touch gesture is reader intent.
    expect(
      streamScrollIntent({
        ours: false,
        previousTop: 1400,
        top: 1390,
        nearBottom: true,
        atBottom: true,
        follow: true,
        readerGesture: true,
      }),
    ).toEqual({ ours: false, nextFollow: false })
  })

  it('keeps following a layout-driven event that did not move the scroll position', () => {
    expect(
      streamScrollIntent({
        ours: false,
        previousTop: 1600,
        top: 1600,
        nearBottom: false,
        atBottom: false,
        follow: true,
        readerGesture: false,
      }),
    ).toEqual({ ours: false, nextFollow: true })
  })
})
