// Hover preview for a picture chip in the composer.
//
// A chip names a path, and a path cannot be drawn. The bytes are read only while
// the pointer rests on the chip, cached per path (the same screenshot is worth
// one read, not one per hover), and dropped on leave — a conversation with ten
// screenshots should not read ten files nobody looked at.
//
// The returned rectangle is viewport coordinates: the chip row scrolls
// horizontally, so a preview placed inside it would be clipped.
//
// Closing the preview cannot rely on `mouseleave` alone. A chip unmounts without
// one when the attachments are sent or cleared, and a pointer that leaves the
// window or scrolls the row away never reports back, which left the preview
// pinned to a stale rectangle. While a preview is open the hook therefore also
// watches the window for the ways a hover can end without the chip noticing.

import { useCallback, useEffect, useRef, useState } from 'react'
import { readImagePreview } from '../../workspace/client'

/** Image families the host will hand back as a data URL. */
export const IMAGE_FILE = /\.(png|jpe?g|gif|webp|bmp|avif|svg)$/i

/** Slack around the chip's rectangle, so a pointer resting on its border edge
    does not blink the preview off. */
const EDGE_SLACK = 4

/** What the hook needs to know about one chip. */
export interface PreviewTarget {
  id: string
  name: string
  kind: string
  path?: string
}

export interface ImageHover {
  id: string
  src: string
  left: number
  top: number
  /** Which side of the anchor the popover grew on; keeps it inside the window. */
  placement: 'above' | 'below'
}

/** The widest popover the CSS can draw, including its padding and border. */
const PREVIEW_MAX_WIDTH = 280
/** Room a popover needs above the anchor before it is placed below instead. */
const PREVIEW_MAX_HEIGHT = 230

/** Is this pointer position outside the chip, allowing for `EDGE_SLACK`? */
function leftTheChip(chip: HTMLElement, event: PointerEvent): boolean {
  const rect = chip.getBoundingClientRect()
  return (
    event.clientX < rect.left - EDGE_SLACK ||
    event.clientX > rect.right + EDGE_SLACK ||
    event.clientY < rect.top - EDGE_SLACK ||
    event.clientY > rect.bottom + EDGE_SLACK
  )
}

export function useImageHoverPreview() {
  const [hover, setHover] = useState<ImageHover | null>(null)
  const cache = useRef(new Map<string, string>())
  /** The chip the pointer is on. The window listeners read it long after the
      React handler that opened the preview has returned. */
  const chipRef = useRef<HTMLElement | null>(null)
  /** Bumped on leave, so a read that finishes late cannot reopen the popover. */
  const request = useRef(0)

  // Stable on purpose: it is both an event handler and an effect dependency, and
  // a fresh identity per render would re-bind every listener below.
  const hide = useCallback(() => {
    request.current += 1
    chipRef.current = null
    setHover(null)
  }, [])

  const show = (target: PreviewTarget, chip: HTMLElement) => {
    if (!target.path || target.kind !== 'file' || !IMAGE_FILE.test(target.name)) return
    chipRef.current = chip
    const rect = chip.getBoundingClientRect()
    // A sent-message chip can sit near the top of the viewport, and a composer
    // chip near the right edge. Placing the popover blindly above/left of the
    // anchor hid it outside the window; flip/clamp so it is always visible.
    const placement: ImageHover['placement'] = rect.top > PREVIEW_MAX_HEIGHT ? 'above' : 'below'
    const maxLeft = Math.max(8, window.innerWidth - PREVIEW_MAX_WIDTH)
    const place = (src: string): ImageHover => ({
      id: target.id,
      src,
      left: Math.max(8, Math.min(rect.left, maxLeft)),
      top: placement === 'above' ? rect.top : rect.bottom,
      placement,
    })
    const cached = cache.current.get(target.path)
    if (cached) {
      setHover(place(cached))
      return
    }
    const token = ++request.current
    void readImagePreview(target.path)
      .then((src) => {
        cache.current.set(target.path!, src)
        if (request.current === token) setHover(place(src))
      })
      // A file that cannot be read is not an error worth a toast: the chip still
      // names it, which is what the reader was checking.
      .catch(() => undefined)
  }

  const open = hover !== null
  useEffect(() => {
    if (!open) return
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') hide()
    }
    // The chip is asked every move instead of once: a chip can be reparented or
    // rebuilt by a re-render, and a detached node cannot be hovered at all.
    const onPointerMove = (event: PointerEvent) => {
      const chip = chipRef.current
      if (!chip || !chip.isConnected) {
        hide()
        return
      }
      if (leftTheChip(chip, event)) hide()
    }
    // `scroll` and `pointerdown` are captured so they are seen even when they
    // land on a descendant that stops propagation.
    window.addEventListener('scroll', hide, true)
    window.addEventListener('resize', hide)
    window.addEventListener('blur', hide)
    window.addEventListener('pointerdown', hide, true)
    window.addEventListener('pointermove', onPointerMove, true)
    window.addEventListener('keydown', onKeyDown)
    document.addEventListener('visibilitychange', hide)
    return () => {
      window.removeEventListener('scroll', hide, true)
      window.removeEventListener('resize', hide)
      window.removeEventListener('blur', hide)
      window.removeEventListener('pointerdown', hide, true)
      window.removeEventListener('pointermove', onPointerMove, true)
      window.removeEventListener('keydown', onKeyDown)
      document.removeEventListener('visibilitychange', hide)
    }
  }, [open, hide])

  return { hover, show, hide }
}
