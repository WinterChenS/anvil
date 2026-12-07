import { act, renderHook, waitFor } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'

const readImagePreview = vi.fn()
vi.mock('../../../workspace/client', () => ({
  readImagePreview: (path: string) => readImagePreview(path),
}))

import { useImageHoverPreview } from '../useImageHover'

/** A chip-shaped element whose rectangle the preview is placed against. */
function chip(): HTMLElement {
  const node = document.createElement('span')
  node.getBoundingClientRect = () =>
    ({ left: 120, top: 640, width: 90, height: 28, right: 210, bottom: 668, x: 120, y: 640, toJSON: () => ({}) }) as DOMRect
  return node
}

const picture = { id: 'picked:/pics/shot.png', name: 'shot.png', kind: 'file', path: '/pics/shot.png' }

afterEach(() => {
  readImagePreview.mockReset()
})

describe('composer image hover', () => {
  it('reads an image once, places it above the chip, and forgets it on leave', async () => {
    readImagePreview.mockResolvedValue('data:image/png;base64,AAA')
    const { result } = renderHook(() => useImageHoverPreview())

    act(() => result.current.show(picture, chip()))
    await waitFor(() => expect(result.current.hover?.src).toBe('data:image/png;base64,AAA'))
    // The preview sits in viewport coordinates because the chip row scrolls.
    expect(result.current.hover).toMatchObject({ id: picture.id, left: 120, top: 640 })

    act(() => result.current.hide())
    expect(result.current.hover).toBeNull()

    // Same file again: the bytes are already known, so no second read.
    act(() => result.current.show(picture, chip()))
    expect(result.current.hover?.src).toBe('data:image/png;base64,AAA')
    expect(readImagePreview).toHaveBeenCalledTimes(1)
  })

  it('ignores a hover that ended before the read did', async () => {
    let resolve: (src: string) => void = () => undefined
    readImagePreview.mockImplementation(
      () => new Promise<string>((done) => {
        resolve = done
      }),
    )
    const { result } = renderHook(() => useImageHoverPreview())

    act(() => result.current.show(picture, chip()))
    act(() => result.current.hide())
    act(() => resolve('data:image/png;base64,LATE'))

    // A late answer must not pop the popover back open.
    expect(result.current.hover).toBeNull()
  })

  it('never asks for a document, a folder or a skill', () => {
    const { result } = renderHook(() => useImageHoverPreview())
    for (const target of [
      { id: 'a', name: 'plan.md', kind: 'file', path: '/x/plan.md' },
      { id: 'b', name: 'pics', kind: 'dir', path: '/x/pics' },
      { id: 'c', name: 'review', kind: 'skill', path: '/skills/review' },
      { id: 'd', name: 'shot.png', kind: 'file' },
    ]) {
      act(() => result.current.show(target, chip()))
      expect(result.current.hover).toBeNull()
    }
    expect(readImagePreview).not.toHaveBeenCalled()
  })
})
