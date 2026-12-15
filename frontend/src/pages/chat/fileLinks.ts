// Local file paths inside an answer, found so they can be shown as chips.
//
// A model names the files it wrote or read as plain prose: an absolute path in
// the middle of a sentence, sometimes in backticks. Those runs become chips the
// reader can act on — and only those. Everything else stays text, because a chip
// that claims something is a file would offer to open what is not there.
//
// Two shapes are recognised, the two the host can actually act on: a Windows
// drive path (`C:\…` or `C:/…`) and a POSIX one (`/…`, `~/…`). A relative path
// is deliberately not one of them: the host resolves a path against nothing.

export interface FilePathHit {
  /** First character of the path, or of the backticks around it. */
  start: number
  /** One past the last character: `text.slice(start, end)` is what was matched. */
  end: number
  /** The path itself, without the backticks or the sentence punctuation. */
  path: string
}

/**
 * Opening and closing delimiters a path may be quoted or wrapped in.
 *
 * A path only starts after one of these. That single rule is what keeps the
 * `/notes/a.html` inside `https://example.com/notes/a.html` from becoming a
 * chip: it follows a host name, not a boundary.
 */
const OPENERS = new Set([
  '(',
  '[',
  '{',
  '<',
  '"',
  "'",
  '‘',
  '“',
  '（',
  '【',
  '「',
  '『',
  '《',
  '=',
  '>',
  '*',
  '_',
  '|',
  // An answer in Chinese often opens a path with full-width punctuation and no
  // space at all. The ASCII `:` is deliberately absent: it is what a URL scheme
  // ends with, and treating it as a boundary would turn `https://x/a.pdf` into a
  // file link.
  '：',
  '，',
  '；',
  '。',
  '！',
  '？',
  '、',
  '—',
])

/** Characters that end a bare path outright, before any trimming. */
const TERMINATORS = new Set([
  '`',
  '"',
  "'",
  '<',
  '>',
  '|',
  '*',
  '[',
  // Chinese prose puts no space between a sentence and the path it names, so the
  // full-width punctuation has to end the run — otherwise `C:\a\b.html，可以打开。`
  // reads as one long token whose last segment is not an extension.
  '，',
  '；',
  '：',
  '。',
  '！',
  '？',
  '、',
  '—',
  '）',
  '】',
  '》',
  '」',
  '』',
  '”',
  '’',
  '（',
  '【',
  '「',
  '『',
  '“',
  '‘',
])

/**
 * Sentence punctuation to drop from the end of a bare path.
 *
 * A path has no whitespace around it, so `见 C:\a\b.html。` and `(see /x/a.md)`
 * would otherwise keep the sentence's own mark as part of the path. Paired right
 * quotes and the full-width forms are here because an answer in Chinese mixes
 * both sets.
 */
const TRAILING = new Set([...'.,;:!?)]}》」』。，；：！？、”’…'])

/** The file name of a path, for the chip's label. */
export function fileNameOf(path: string): string {
  const parts = path.split(/[\\/]/)
  return parts[parts.length - 1] || path
}

/** The lower-case extension of a path, without the dot; `''` when it has none. */
function extensionOf(path: string): string {
  // A fragment or query is not part of the name a previewer looks at.
  const name = fileNameOf(path.split(/[?#]/)[0])
  const dot = name.lastIndexOf('.')
  return dot > 0 ? name.slice(dot + 1).toLowerCase() : ''
}

/**
 * Whether the preview pane can draw this file.
 *
 * The families are the ones `anvil_session::preview::kind_of` can name: pictures,
 * markdown, HTML, tables, docx and PDF travel as bytes or markup, and the plain
 * text family is handed over as text. An unknown extension is *not* previewable
 * even though the host would fall back to reading it as text: a `.bin` or a `.so`
 * shown as mojibake is worse than no preview, and the chip's menu still offers
 * the system's own application for it.
 */
export function isPreviewablePath(path: string): boolean {
  return PREVIEWABLE.has(extensionOf(path))
}

const PREVIEWABLE = new Set([
  // pictures
  'png',
  'jpg',
  'jpeg',
  'gif',
  'webp',
  'bmp',
  'avif',
  'svg',
  // markup the pane renders
  'md',
  'markdown',
  'mdx',
  'html',
  'htm',
  // tables
  'csv',
  'tsv',
  'xlsx',
  'xls',
  'xlsm',
  // documents
  'docx',
  'pdf',
  // plain text
  'txt',
  'log',
  'json',
  'yaml',
  'yml',
  'xml',
  'toml',
  'ini',
  'cfg',
  'ts',
  'tsx',
  'js',
  'jsx',
  'css',
  'scss',
  'sh',
  'bash',
  'py',
  'rs',
  'go',
  'java',
  'sql',
])

/**
 * Every local file path in `text`, in order and without overlaps.
 *
 * The scan is a single pass. A backticked run is taken whole first, so a path
 * that was quoted because it has spaces survives; anywhere else a path may not
 * cross whitespace, which is what keeps an ordinary sentence out of one.
 */
export function findFilePaths(text: string): FilePathHit[] {
  const hits: FilePathHit[] = []
  let index = 0
  while (index < text.length) {
    if (text[index] === '`') {
      const close = text.indexOf('`', index + 1)
      const inner = close > index + 1 ? text.slice(index + 1, close) : ''
      // The span covers both backticks: a caller replacing it replaces the
      // quoting too, and the chip's own label is the file name.
      if (!/[\r\n]/.test(inner) && looksLikeFile(inner.trim())) {
        hits.push({ start: index, end: close + 1, path: inner.trim() })
        index = close + 1
        continue
      }
      index += 1
      continue
    }
    if (!startsPath(text, index)) {
      index += 1
      continue
    }
    const hit = scanBare(text, index)
    if (hit) {
      hits.push(hit)
      index = hit.end
      continue
    }
    index += 1
  }
  return hits
}

/** Whether a path may start at `index`: a drive, `~/` or a single `/`. */
function startsPath(text: string, index: number): boolean {
  if (index > 0) {
    const before = text[index - 1]
    if (!/\s/.test(before) && !OPENERS.has(before)) return false
  }
  const rest = text.slice(index, index + 8)
  if (/^[A-Za-z]:[\\/]/.test(rest)) return true
  if (rest.startsWith('~/')) return true
  if (text[index] !== '/') return false
  // `//` is a URL's authority, a UNC share or a comment marker, never a path
  // this page can hand to the host as a local file.
  return text[index + 1] !== '/'
}

/** Consume one bare path from `start`, or nothing when it is not a file. */
function scanBare(text: string, start: number): FilePathHit | null {
  let end = start
  while (end < text.length) {
    const char = text[end]
    if (/\s/.test(char) || TERMINATORS.has(char)) break
    end += 1
  }
  while (end > start && TRAILING.has(text[end - 1])) end -= 1
  if (end === start) return null
  const path = text.slice(start, end)
  return looksLikeFile(path) ? { start, end, path } : null
}

/**
 * Whether this string is an absolute path to a file.
 *
 * A separator plus a last segment that ends in an extension: `/v1/models` and
 * `C:\Users\winte` are both real paths to something, but neither is a file this
 * page can open, so neither becomes a chip.
 */
function looksLikeFile(value: string): boolean {
  if (!isAbsolute(value)) return false
  if (!/[\\/]/.test(value)) return false
  const name = fileNameOf(value.split(/[?#]/)[0])
  const dot = name.lastIndexOf('.')
  return dot > 0 && /^[A-Za-z0-9]{1,8}$/.test(name.slice(dot + 1))
}

function isAbsolute(value: string): boolean {
  if (/^[A-Za-z]:[\\/]/.test(value)) return true
  if (value.startsWith('~/')) return true
  return value.startsWith('/') && !value.startsWith('//')
}
