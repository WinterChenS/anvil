// Hover preview for a picture chip in the composer.
//
// A chip names a path, and a path cannot be drawn. The bytes are read only while
// the pointer rests on the chip, cached per path (the same screenshot is worth
// one read, not one per hover), and dropped on leave — a conversation with ten
// screenshots should not read ten files nobody looked at.
//
// The returned rectangle is viewport coordinates: the chip row scrolls
// horizontally, so a preview placed inside it would be clipped.

import { useRef, useState } from 'react'
import { readImagePreview } from '../../workspace/client'

/** Image families the host will hand back as a data URL. */
export const IMAGE_FILE = /\.(png|jpe?g|gif|webp|bmp|avif|svg)$/i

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
}

export function useImageHoverPreview() {
  const [hover, setHover] = useState<ImageHover | null>(null)
  const cache = useRef(new Map<string, string>())
  /** Bumped on leave, so a read that finishes late cannot reopen the popover. */
  const request = useRef(0)

  const show = (target: PreviewTarget, chip: HTMLElement) => {
    if (!target.path || target.kind !== 'file' || !IMAGE_FILE.test(target.name)) return
    const rect = chip.getBoundingClientRect()
    const place = (src: string): ImageHover => ({
      id: target.id,
      src,
      left: rect.left,
      top: rect.top,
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

  const hide = () => {
    request.current += 1
    setHover(null)
  }

  return { hover, show, hide }
}
