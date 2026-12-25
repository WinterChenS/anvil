// Attachment placeholders inside the composer draft.
//
// A pasted picture or picked file is not just a chip above the field: it gets a
// short, referencable token in the text itself (`[图片1]` / `[Image1]`), so the
// reader can write "compare [图片1] with [文件2]". The token is the display
// name; the host replaces it with the real absolute path when folding the
// prompt for the agent. Keeping this logic out of the component makes the
// numbering and caret arithmetic testable without a webview.

export interface TokenAttachment {
  id?: string
  name: string
  kind: 'file' | 'dir' | 'skill'
  path?: string
  alias?: string
  size?: string
}

const IMAGE_EXTENSIONS = new Set(['png', 'jpg', 'jpeg', 'gif', 'webp', 'bmp', 'avif', 'svg'])

function extensionOf(value: string): string {
  const clean = value.replace(/[?#].*$/, '')
  const match = /\.([a-z0-9]+)$/i.exec(clean)
  return match ? match[1].toLowerCase() : ''
}

/** Whether an attachment is a picture the model can see, by its real name. */
export function isImageAttachment(attachment: Pick<TokenAttachment, 'path' | 'name'>): boolean {
  const fromPath = extensionOf(attachment.path ?? '')
  if (fromPath) return IMAGE_EXTENSIONS.has(fromPath)
  return IMAGE_EXTENSIONS.has(extensionOf(attachment.name))
}

export type AttachmentLanguage = 'zh-CN' | 'en-US'

function prefixFor(
  attachment: Pick<TokenAttachment, 'path' | 'name' | 'kind'>,
  language: AttachmentLanguage,
): string {
  const english = language === 'en-US'
  if (attachment.kind === 'dir') return english ? 'Folder' : '文件夹'
  if (isImageAttachment(attachment)) return english ? 'Image' : '图片'
  return english ? 'File' : '文件'
}

/**
 * The next free display token for one attachment, e.g. `[图片1]`.
 * Existing aliases are never reused while their attachment is still present.
 */
export function nextAttachmentAlias(
  attachment: Pick<TokenAttachment, 'path' | 'name' | 'kind'>,
  existing: Pick<TokenAttachment, 'alias'>[],
  language: AttachmentLanguage = 'zh-CN',
): string {
  const prefix = prefixFor(attachment, language)
  const used = new Set(existing.map((item) => item.alias).filter(Boolean))
  let index = 1
  while (used.has(`[${prefix}${index}]`)) index += 1
  return `[${prefix}${index}]`
}

/** Locate every occurrence of the attachment aliases in a draft. */
export function aliasRanges(
  text: string,
  aliases: string[],
): { alias: string; start: number; end: number }[] {
  const ranges: { alias: string; start: number; end: number }[] = []
  for (const alias of aliases) {
    if (!alias) continue
    let at = text.indexOf(alias)
    while (at >= 0) {
      ranges.push({ alias, start: at, end: at + alias.length })
      at = text.indexOf(alias, at + alias.length)
    }
  }
  return ranges.sort((left, right) => left.start - right.start)
}

/**
 * Insert attachment placeholders at the caret (or over the selection).
 *
 * A token is a block of prose, so it leaves one breathing space on each side
 * unless the neighbour is whitespace or punctuation. The returned caret sits
 * after that trailing space, ready for the next word.
 */
export function insertAttachmentTokens(
  text: string,
  start: number,
  end: number,
  tokens: string[],
): { value: string; caret: number } {
  if (tokens.length === 0) return { value: text, caret: start }
  const from = Math.max(0, Math.min(start, text.length))
  const to = Math.max(from, Math.min(end, text.length))
  const before = text.slice(0, from)
  const after = text.slice(to)
  const body = tokens.join(' ')
  const lead =
    before.length > 0 && !/\s$/.test(before) && !/[（(【\[]$/.test(before) ? ' ' : ''
  // Always leave a space after the token when the field ends there (or before
  // an ordinary word), so the reader can keep typing without gluing text to
  // `[文件1]`; punctuation does not want one.
  const trail = /^\s/.test(after) || /^[,.，。；;：:！!？?)）\]】]/.test(after) ? '' : ' '
  const inserted = `${lead}${body}${trail}`
  return { value: before + inserted + after, caret: before.length + inserted.length }
}

/** Remove one display token from the draft when its attachment is withdrawn. */
export function removeAttachmentToken(text: string, alias: string): string {
  if (!alias) return text
  const at = text.indexOf(alias)
  if (at < 0) return text
  let end = at + alias.length
  // Swallow one separator the insertion added so removal does not leave a
  // double space or a dangling comma-space behind.
  if (text[end] === ' ') {
    end += 1
  } else if (at > 0 && text[at - 1] === ' ') {
    // Keep the reader's own leading word boundary.
  }
  return text.slice(0, at) + text.slice(end)
}
