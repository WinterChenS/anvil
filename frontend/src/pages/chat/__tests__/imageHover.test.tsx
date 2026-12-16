import { act, cleanup, renderHook, waitFor } from '@testing-library/react'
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

/** A chip that is really in the document, as a composer chip always is. */
function mountedChip(): HTMLElement {
  const node = chip()
  document.body.append(node)
  return node
}

/** Point the pointer somewhere, on the window, the way the browser reports it. */
function movePointer(clientX: number, clientY: number) {
  act(() => {
    window.dispatchEvent(new MouseEvent('pointermove', { clientX, clientY }))
  })
}

const picture = { id: 'picked:/pics/shot.png', name: 'shot.png', kind: 'file', path: '/pics/shot.png' }

/** Open a preview on a chip already showing the cached bytes for `picture`. */
async function opened() {
  readImagePreview.mockResolvedValue('data:image/png;base64,AAA')
  const { result } = renderHook(() => useImageHoverPreview())
  const node = mountedChip()
  act(() => result.current.show(picture, node))
  await waitFor(() => expect(result.current.hover?.src).toBe('data:image/png;base64,AAA'))
  return { result, node }
}


afterEach(() => {
  // Every open preview holds window listeners; unmount them so one case cannot
  // close another's popover.
  cleanup()
  document.body.innerHTML = ''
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

  it('flips below a chip near the top and clamps a chip near the right edge', async () => {
    readImagePreview.mockResolvedValue('data:image/png;base64,AAA')
    const { result } = renderHook(() => useImageHoverPreview())
    const nearTop = document.createElement('span')
    nearTop.getBoundingClientRect = () =>
      ({ left: 900, top: 100, width: 80, height: 24, right: 980, bottom: 124, x: 900, y: 100, toJSON: () => ({}) }) as DOMRect
    document.body.append(nearTop)
    act(() => result.current.show(picture, nearTop))
    await waitFor(() => expect(result.current.hover?.src).toBe('data:image/png;base64,AAA'))
    expect(result.current.hover).toMatchObject({ placement: 'below', top: 124, left: 744 })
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

  it('closes the preview when the surface under it scrolls', async () => {
    const { result } = await opened()
    // The chip stays mounted; the row scrolling moved it out from under the
    // pointer, and no mouseleave follows.
    act(() => {
      window.dispatchEvent(new Event('scroll'))
    })
    expect(result.current.hover).toBeNull()
  })

  it('closes the preview when the pointer moves off the chip and keeps it while inside', async () => {
    const { result } = await opened()
    // Still on the chip: a jitter of a pixel or two must not blink it away.
    movePointer(121, 641)
    expect(result.current.hover).not.toBeNull()

    movePointer(900, 900)
    expect(result.current.hover).toBeNull()
  })

  it('closes the preview when the chip is gone from the document', async () => {
    const { result, node } = await opened()
    // Sending the message clears the chips, taking the node that would have
    // reported the leave with it.
    node.remove()
    movePointer(120, 640)
    expect(result.current.hover).toBeNull()
  })

  it('closes the preview on Escape', async () => {
    const { result } = await opened()
    act(() => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }))
    })
    expect(result.current.hover).toBeNull()
  })
})
