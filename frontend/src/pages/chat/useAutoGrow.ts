import { useCallback, useEffect, useLayoutEffect, useRef, type RefObject } from 'react'

/**
 * The composer grows with its text.
 *
 * Two layers are involved: the field itself, and a copy of the draft laid out in
 * a hidden "sizer" at the field's width. The height comes from the sizer because
 * `scrollHeight` on the field floors at the field's current height — a box that
 * grew to ten lines could never report that it should shrink back to two.
 *
 * The height is written as an inline pixel value so CSS can animate it. Keeping
 * the clamp in CSS (`min-height` / `max-height`) rather than here means the cap
 * follows the window: a short window gets a smaller box.
 */

/**
 * Used when no stylesheet answers (tests, or a host that ships no CSS). The
 * value is the resting two lines the stylesheet derives: two 13.5px lines at
 * the composer's 1.65 line height plus its 12px/4px padding.
 */
export const COMPOSER_MIN_HEIGHT = 61
export const COMPOSER_MAX_HEIGHT = 240

/** Height the field should take for `content` pixels of draft. */
export function clampComposerHeight(content: number, min: number, max: number): number {
  if (!Number.isFinite(content)) return min
  const ceiling = Math.max(min, max)
  return Math.round(Math.min(Math.max(content, min), ceiling))
}

/**
 * A computed style bound in pixels, or `null` when the property is `none` /
 * `auto` / missing — `parseFloat('none')` is `NaN`, not `0`.
 */
export function readHeightBound(value: string): number | null {
  const parsed = Number.parseFloat(value)
  return Number.isFinite(parsed) && parsed > 0 ? parsed : null
}

export function useAutoGrow(
  fieldRef: RefObject<HTMLTextAreaElement | null>,
  sizerRef: RefObject<HTMLElement | null>,
  value: string,
  onGrow?: (height: number) => void,
): void {
  // The callback is only a notification; keeping it in a ref means a new
  // closure per render does not re-measure the box.
  const grow = useRef(onGrow)
  grow.current = onGrow

  const measure = useCallback(() => {
    const field = fieldRef.current
    const sizer = sizerRef.current
    if (!field || !sizer) return
    const style = window.getComputedStyle(field)
    const min = readHeightBound(style.minHeight) ?? COMPOSER_MIN_HEIGHT
    const max = readHeightBound(style.maxHeight) ?? COMPOSER_MAX_HEIGHT
    const content = sizer.offsetHeight
    const height = clampComposerHeight(content, min, max)
    if (field.style.height !== `${height}px`) field.style.height = `${height}px`
    // The scrollbar appears exactly when the draft no longer fits. Frozen while
    // the box is still animating: the height, not the content, decides.
    field.dataset.overflow = content > max + 1 ? 'true' : 'false'
    // Animating the first measurement would open the page with the box growing
    // from its CSS height; the transition only arms once a real height is set.
    field.dataset.grown = 'true'
    grow.current?.(height)
  }, [fieldRef, sizerRef])

  useLayoutEffect(() => {
    measure()
  }, [measure, value])

  // A wider or narrower pane re-wraps the draft without changing it, which no
  // effect keyed on the text would notice.
  useEffect(() => {
    if (typeof ResizeObserver !== 'function') return
    const field = fieldRef.current
    if (!field) return
    const observer = new ResizeObserver(() => measure())
    observer.observe(field)
    return () => observer.disconnect()
  }, [fieldRef, measure])
}
