/**
 * Shared model for the app-wide text editing context menu.
 *
 * Every free-text input (textarea, text-like input types, contenteditable)
 * gets the same right-click editing menu. Checkbox/radio/file/number/date/range/
 * colour/hidden/submit/button inputs are deliberately excluded: their values
 * are tokens or constrained formats, not prose, and rewriting them would break
 * their controls.
 */

/** An editable text field targeted by the global context menu. */
export type EditableTextField = HTMLInputElement | HTMLTextAreaElement | HTMLElement

/** Input types whose value is free text. `number` is intentionally excluded. */
const TEXT_INPUT_TYPES = new Set(['text', 'search', 'email', 'url', 'tel', 'password'])

function clamp(value: number, min: number, max: number): number {
  return Math.max(min, Math.min(value, max))
}

function asElement(target: EventTarget | null): Element | null {
  if (!target || typeof target !== 'object') return null
  const node = target as Partial<Node>
  if (node.nodeType === 1) return target as Element
  if (node.nodeType === 3 || node.nodeType === 11) {
    return (target as Node).parentElement ?? null
  }
  return (target as { parentElement?: Element | null }).parentElement ?? null
}

/**
 * Resolve the editable text field under an event target. Returns null for
 * non-text controls (checkbox, radio, number, date…) and ordinary page areas so
 * the caller leaves those surfaces to their own menu/guard.
 */
export function resolveEditableTextField(target: EventTarget | null): EditableTextField | null {
  const element = asElement(target)
  if (!element || typeof element.closest !== 'function') return null

  const input = element.closest('input')
  if (input) {
    // `input.type` normalises missing/invalid type attributes to 'text'.
    const type = (input.type || 'text').toLowerCase()
    return TEXT_INPUT_TYPES.has(type) ? input : null
  }

  const textarea = element.closest('textarea')
  if (textarea) return textarea

  const editable = element.closest('[contenteditable]')
  if (editable) {
    const attr = (editable.getAttribute('contenteditable') ?? '').trim().toLowerCase()
    if (attr === 'false') return null
    return editable as HTMLElement
  }

  return null
}

function isTextControl(field: EditableTextField): field is HTMLInputElement | HTMLTextAreaElement {
  const tag = field.tagName.toUpperCase()
  return tag === 'INPUT' || tag === 'TEXTAREA'
}

export function isFieldDisabled(field: EditableTextField): boolean {
  if (isTextControl(field)) {
    if (field.disabled) return true
    try {
      return typeof field.matches === 'function' && field.matches(':disabled')
    } catch {
      return false
    }
  }
  return field.getAttribute('aria-disabled') === 'true'
}

export function isFieldReadOnly(field: EditableTextField): boolean {
  if (isTextControl(field)) return field.readOnly
  return field.getAttribute('aria-readonly') === 'true'
}

export function isPasswordField(field: EditableTextField): boolean {
  return field.tagName.toUpperCase() === 'INPUT' && (field as HTMLInputElement).type.toLowerCase() === 'password'
}

export function readFieldValue(field: EditableTextField): string {
  return isTextControl(field) ? field.value : (field.textContent ?? '')
}

export function focusField(field: EditableTextField): void {
  try {
    field.focus({ preventScroll: true })
  } catch {
    try {
      field.focus()
    } catch {
      // Detached/disabled fields can refuse focus.
    }
  }
}

function locateTextPoint(field: HTMLElement, targetOffset: number): { node: Node; offset: number } {
  const doc = field.ownerDocument
  const walker = doc.createTreeWalker(field, 4 /* NodeFilter.SHOW_TEXT */)
  let remaining = Math.max(0, targetOffset)
  let node = walker.nextNode() as Text | null
  while (node) {
    const length = node.data.length
    if (remaining <= length) return { node, offset: remaining }
    remaining -= length
    node = walker.nextNode() as Text | null
  }
  return { node: field, offset: field.childNodes.length }
}

function setContentEditableSelection(field: HTMLElement, start: number, end: number): void {
  const doc = field.ownerDocument
  const selection = doc.getSelection?.()
  if (!selection) return
  try {
    const range = doc.createRange()
    const from = locateTextPoint(field, start)
    const to = locateTextPoint(field, end)
    range.setStart(from.node, from.offset)
    range.setEnd(to.node, to.offset)
    selection.removeAllRanges()
    selection.addRange(range)
  } catch {
    // A detached or non-editable host cannot hold a document selection.
  }
}

function offsetWithinField(
  field: HTMLElement,
  node: Node,
  offset: number,
  valueLength: number,
): number | null {
  if (node !== field && !field.contains(node)) return null
  const doc = field.ownerDocument
  try {
    const range = doc.createRange()
    range.selectNodeContents(field)
    range.setEnd(node, offset)
    return clamp(range.toString().length, 0, valueLength)
  } catch {
    return null
  }
}

function readContentEditableSelection(
  field: HTMLElement,
  valueLength: number,
): { start: number; end: number } {
  const selection = field.ownerDocument.getSelection?.()
  if (!selection || selection.rangeCount === 0) {
    return { start: valueLength, end: valueLength }
  }
  const range = selection.getRangeAt(0)
  const start = offsetWithinField(field, range.startContainer, range.startOffset, valueLength)
  const end = offsetWithinField(field, range.endContainer, range.endOffset, valueLength)
  if (start === null || end === null) {
    return { start: valueLength, end: valueLength }
  }
  return { start: Math.min(start, end), end: Math.max(start, end) }
}

export function readFieldSelection(
  field: EditableTextField,
  value: string,
): { start: number; end: number } {
  if (!isTextControl(field)) return readContentEditableSelection(field, value.length)
  try {
    const rawStart = field.selectionStart
    const rawEnd = field.selectionEnd
    if (typeof rawStart === 'number' && typeof rawEnd === 'number') {
      const start = clamp(Math.min(rawStart, rawEnd), 0, value.length)
      const end = clamp(Math.max(rawStart, rawEnd), start, value.length)
      return { start, end }
    }
  } catch {
    // Some constrained input types (email) expose no selection API.
  }
  return { start: value.length, end: value.length }
}

export function restoreFieldSelection(field: EditableTextField, start: number, end: number): void {
  const value = readFieldValue(field)
  const from = clamp(Math.min(start, end), 0, value.length)
  const to = clamp(Math.max(start, end), from, value.length)
  if (!isTextControl(field)) {
    setContentEditableSelection(field, from, to)
    return
  }
  try {
    field.setSelectionRange(from, to)
  } catch {
    // Email and other constrained input types cannot restore a text selection.
  }
}

export function selectField(field: EditableTextField): void {
  focusField(field)
  if (isTextControl(field)) {
    try {
      field.select()
    } catch {
      // Some input types do not allow select(); leave focus where it is.
    }
    return
  }
  const doc = field.ownerDocument
  const selection = doc.getSelection?.()
  if (!selection) return
  try {
    const range = doc.createRange()
    range.selectNodeContents(field)
    selection.removeAllRanges()
    selection.addRange(range)
  } catch {
    // Detached contenteditable host.
  }
}

/**
 * Write through the native prototype setter so React's own value property
 * override / `_valueTracker` still holds the old value and the dispatched
 * `input` event reaches React's `onChange`. The caret/selection is placed
 * before the event so controlled sanitizers/mentions see a real edit.
 */
export function writeFieldValue(
  field: EditableTextField,
  value: string,
  start: number,
  end = start,
): void {
  if (!isTextControl(field)) {
    field.textContent = value
    focusField(field)
    restoreFieldSelection(field, start, end)
    const EventCtor = field.ownerDocument?.defaultView?.Event ?? Event
    field.dispatchEvent(new EventCtor('input', { bubbles: true }))
    focusField(field)
    return
  }

  const view = field.ownerDocument?.defaultView
  const prototype =
    field.tagName.toUpperCase() === 'TEXTAREA'
      ? view?.HTMLTextAreaElement?.prototype ?? HTMLTextAreaElement.prototype
      : view?.HTMLInputElement?.prototype ?? HTMLInputElement.prototype
  const setter = Object.getOwnPropertyDescriptor(prototype, 'value')?.set
  if (setter) setter.call(field, value)
  else field.value = value

  focusField(field)
  restoreFieldSelection(field, start, end)
  const EventCtor = view?.Event ?? Event
  field.dispatchEvent(new EventCtor('input', { bubbles: true }))
  focusField(field)
}
