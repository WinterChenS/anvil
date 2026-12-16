import { describe, expect, it, vi } from 'vitest'
import { pastedImageFiles, pastedName, savePastedImages } from '../paste'

const host = vi.hoisted(() => ({
  savePastedImage: vi.fn(async (name: string, _dataUrl: string) => `/attachments/${name}`),
}))
vi.mock('../../../workspace/client', () => ({
  savePastedImage: (name: string, dataUrl: string) => host.savePastedImage(name, dataUrl),
}))

/** One clipboard item, shaped as the webview reports it. */
function item(type: string, kind = 'file', file: File | null = null) {
  return { kind, type, getAsFile: () => file }
}

describe('pasted pictures', () => {
  it('takes the picture items and leaves everything else to the field', () => {
    const shot = new File([new Uint8Array([1, 2])], 'image.png', { type: 'image/png' })
    const files = pastedImageFiles([
      item('text/plain', 'string'),
      item('text/html', 'string'),
      item('image/png', 'file', shot),
      // A file the host would refuse must not become a chip and then fail.
      item('application/pdf', 'file', new File([], 'report.pdf')),
    ])
    expect(files).toEqual([shot])
  })

  it('collapses one clipboard picture reported twice by the webview', () => {
    const shot = new File([new Uint8Array([1, 2])], 'image.png', { type: 'image/png' })
    const clone = new File([new Uint8Array([1, 2])], 'image.png', { type: 'image/png' })
    // Same metadata or same File object: one paste is one attachment.
    expect(pastedImageFiles([item('image/png', 'file', shot), item('image/png', 'file', shot)])).toEqual([shot])
    expect(pastedImageFiles([item('image/png', 'file', shot), item('image/png', 'file', clone)])).toEqual([shot])
  })

  it('writes identical bytes once even when their names differ', async () => {
    host.savePastedImage.mockClear()
    const first = new File([new Uint8Array([1, 2, 3])], 'one.png', { type: 'image/png' })
    const second = new File([new Uint8Array([1, 2, 3])], 'two.png', { type: 'image/png' })
    const paths = await savePastedImages([first, second])
    expect(paths).toHaveLength(1)
    expect(host.savePastedImage).toHaveBeenCalledTimes(1)
  })

  it('names a clipboard picture after its type, not after every other paste', () => {
    // A webview names a pasted screenshot `image.png`, which is the same name
    // for every screenshot a reader ever takes.
    expect(pastedName(new File([], 'image.png', { type: 'image/png' }), 1_700_000_000_000)).toBe(
      'pasted-1700000000000.png',
    )
    expect(pastedName(new File([], '', { type: 'image/jpeg' }), 42)).toBe('pasted-42.jpg')
    expect(pastedName(new File([], 'blob', { type: 'image/webp' }), 42)).toBe('pasted-42.webp')
    // A name the reader can recognise is worth keeping.
    expect(
      pastedName(new File([], 'Screenshot 2026-01-02 at 10.00.00.png', { type: 'image/png' })),
    ).toBe('Screenshot 2026-01-02 at 10.00.00.png')
  })
})
