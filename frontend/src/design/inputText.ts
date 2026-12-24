/**
 * Shared text sanitizing for editable fields.
 *
 * WebKit/macOS input occasionally injects non-printable C0/C1 controls (for
 * example U+001D from a synthetic key event). They have no glyph, so they paint
 * as tofu boxes and leak into stored state. Strip them while keeping ordinary
 * text, Chinese, emoji, combining characters, newline, tab and spaces.
 */
const CONTROL_CHARS = /[\u0000-\u0008\u000B\u000C\u000E-\u001F\u007F-\u009F]/g

export function isControlChar(code: number): boolean {
  return (
    (code >= 0x00 && code <= 0x08) ||
    code === 0x0b ||
    code === 0x0c ||
    (code >= 0x0e && code <= 0x1f) ||
    (code >= 0x7f && code <= 0x9f)
  )
}

/** Remove non-printable control characters from editable text. */
export function sanitizeInputText(text: string): string {
  return text.replace(CONTROL_CHARS, '')
}

export type InputTextEdit = {
  value: string
  start: number
  end: number
  changed: boolean
}

/**
 * Sanitize an edit while carrying the caret/selection through. Each removed
 * character before a caret index shifts that index left by one, so a cleaned
 * edit keeps the caret where the reader was typing instead of jumping to the
 * end. A clean edit keeps its exact selection and is not marked changed.
 */
export function sanitizeInputEdit(
  value: string,
  selectionStart: number | null,
  selectionEnd: number | null,
): InputTextEdit {
  const clean = sanitizeInputText(value)
  if (clean === value) {
    const start = selectionStart ?? value.length
    const end = selectionEnd ?? start
    return { value, start, end, changed: false }
  }
  const adjust = (index: number | null): number => {
    if (index === null || !Number.isFinite(index)) return clean.length
    const clamped = Math.max(0, Math.min(value.length, index))
    let removed = 0
    for (let cursor = 0; cursor < clamped; cursor += 1) {
      if (isControlChar(value.charCodeAt(cursor))) removed += 1
    }
    return Math.max(0, Math.min(clean.length, clamped - removed))
  }
  const start = adjust(selectionStart)
  const end = selectionEnd === null ? start : adjust(selectionEnd)
  return {
    value: clean,
    start: Math.min(start, end),
    end: Math.max(start, end),
    changed: true,
  }
}
