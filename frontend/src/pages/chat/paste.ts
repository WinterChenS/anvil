// Pictures the reader pastes into the composer.
//
// A screenshot is usually pasted, not picked: it exists on the clipboard, never
// on disk. The composer refers to attachments by path because the turn reads the
// file itself, so a pasted picture has to be written once and remembered by the
// path the host chose.
//
// Only pictures travel this way. Pasting text, code or a table stays the
// textarea's job — taking over the paste would be a worse text editor.

import { savePastedImage } from '../../workspace/client'

/** The picture families the host can both write and preview. */
export const PASTED_IMAGE_TYPES = ['image/png', 'image/jpeg', 'image/gif', 'image/webp', 'image/bmp']

/** One item of a clipboard, as much of it as this module reads. */
export interface ClipboardItemLike {
  kind: string
  type: string
  getAsFile: () => File | null
}

/**
 * The pictures on the clipboard, in order.
 *
 * A webview reports a pasted screenshot as a file item, sometimes without a
 * name. Anything that is not a picture the host accepts is left alone, so a
 * pasted HTML fragment still becomes text.
 */
export function pastedImageFiles(items: ClipboardItemLike[]): File[] {
  const files: File[] = []
  for (const item of items) {
    if (item.kind !== 'file' || !PASTED_IMAGE_TYPES.includes(item.type.toLowerCase())) continue
    const file = item.getAsFile()
    if (file) files.push(file)
  }
  return files
}

/**
 * What to call a pasted picture.
 *
 * A clipboard file is often named `image.png`, and the host is what makes the
 * name unique, so a timestamp is more informative than a name every paste
 * shares. A file that does carry a real name keeps it.
 */
export function pastedName(file: File, now = Date.now()): string {
  const suffix = file.type === 'image/jpeg' ? 'jpg' : file.type.replace('image/', '')
  const named = file.name ?? ''
  const stem = named.replace(/\.[^.]+$/, '').trim()
  if (stem && stem !== 'image' && stem !== 'blob') return `${stem}.${suffix}`
  return `pasted-${now}.${suffix}`
}

/** A file's bytes as the data URL the host decodes. */
export function readAsDataUrl(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader()
    reader.onerror = () => reject(new Error(`could not read ${file.name || 'the picture'}`))
    reader.onload = () => {
      const result = reader.result
      if (typeof result === 'string') resolve(result)
      else reject(new Error(`could not read ${file.name || 'the picture'}`))
    }
    reader.readAsDataURL(file)
  })
}

/**
 * Write every pasted picture and return the paths, in the order they arrived.
 *
 * A picture that fails to save is reported rather than dropped silently: the
 * reader pasted it on purpose, and a turn that quietly ran without it would
 * answer a different question.
 */
export async function savePastedImages(files: File[]): Promise<string[]> {
  const paths: string[] = []
  for (const file of files) {
    const dataUrl = await readAsDataUrl(file)
    paths.push(await savePastedImage(pastedName(file), dataUrl))
  }
  return paths
}
