import { sanitizeInputEdit } from '../design/inputText'

/**
 * Input types whose value is free text. Checkbox/radio/file/number/date/range/
 * colour/hidden/submit/button are deliberately excluded: their values are
 * tokens or constrained formats, not prose, and rewriting them would break
 * their controls.
 */
const TEXT_INPUT_TYPES = new Set(['text', 'search', 'email', 'url', 'tel', 'password'])

type EditableTextElement = HTMLInputElement | HTMLTextAreaElement

function isEditableTextTarget(target: EventTarget | null): target is EditableTextElement {
  if (!target || typeof target !== 'object') return false
  const element = target as Partial<Element>
  const tag = typeof element.tagName === 'string' ? element.tagName.toUpperCase() : ''
  if (tag === 'TEXTAREA') return true
  if (tag !== 'INPUT') return false
  const input = target as HTMLInputElement
  // `input.type` normalises missing/invalid type attributes to 'text'.
  const type = (input.type || 'text').toLowerCase()
  return TEXT_INPUT_TYPES.has(type)
}

function canSanitizeTarget(target: EventTarget | null): target is EditableTextElement {
  if (!isEditableTextTarget(target)) return false
  return !target.disabled && !target.readOnly
}

/**
 * Write through the native prototype setter so React's own value property
 * override / `_valueTracker` is not consulted. The tracker still holds the raw
 * value while the DOM holds the clean one, so React's delegated input listener
 * sees a real change and calls `onChange` with the sanitized text.
 */
function writeNativeValue(element: EditableTextElement, value: string): void {
  const view = element.ownerDocument?.defaultView
  const prototype =
    element.tagName.toUpperCase() === 'TEXTAREA'
      ? view?.HTMLTextAreaElement?.prototype ?? HTMLTextAreaElement.prototype
      : view?.HTMLInputElement?.prototype ?? HTMLInputElement.prototype
  const setter = Object.getOwnPropertyDescriptor(prototype, 'value')?.set
  if (setter) {
    setter.call(element, value)
  } else {
    element.value = value
  }
}

/**
 * Sanitize one editable element in place and keep its caret/selection beside
 * the same logical text. Returns true when the value changed.
 */
export function sanitizeEditableElement(element: EditableTextElement): boolean {
  if (!canSanitizeTarget(element)) return false
  const raw = element.value
  if (!raw) return false

  let selectionStart: number | null = null
  let selectionEnd: number | null = null
  try {
    selectionStart = element.selectionStart
    selectionEnd = element.selectionEnd
  } catch {
    // Some input types (email) do not expose selection APIs.
  }

  const edit = sanitizeInputEdit(raw, selectionStart, selectionEnd)
  if (!edit.changed) return false

  writeNativeValue(element, edit.value)

  if (selectionStart !== null) {
    try {
      // Does not focus the field; unsupported types throw and are ignored.
      element.setSelectionRange(edit.start, edit.end)
    } catch {
      // Email and other constrained types cannot restore a text selection.
    }
  }
  return true
}

type Listener = {
  type: string
  handler: (event: Event) => void
  options: AddEventListenerOptions
}

type DocumentState = {
  refs: number
  composing: WeakSet<Element>
  remove: () => void
}

const installedDocs = new WeakMap<Document, DocumentState>()

/**
 * Install one capture-phase sanitizer per document. It covers every current
 * and future `<input>`/`<textarea>` in the document, including portals and
 * dynamically added dialogs. Repeated installs share the same listeners; each
 * call returns an idempotent uninstall that releases its own reference.
 */
export function installInputSanitizer(doc: Document = document): () => void {
  let state = installedDocs.get(doc)
  if (!state) {
    const composing = new WeakSet<Element>()
    const pendingNotify = new WeakSet<Element>()

    const dispatchInput = (target: EditableTextElement) => {
      if (!target.isConnected) return
      const EventCtor = target.ownerDocument?.defaultView?.Event ?? Event
      target.dispatchEvent(new EventCtor('input', { bubbles: true }))
    }

    const sanitizeFromEvent = (event: Event) => {
      const target = event.target
      if (!canSanitizeTarget(target)) return
      if (composing.has(target)) return
      const native = event as InputEvent
      if (native.isComposing) return
      sanitizeEditableElement(target)
    }

    const onCompositionStart = (event: Event) => {
      const target = event.target
      if (canSanitizeTarget(target)) composing.add(target)
    }

    const onCompositionEndCapture = (event: Event) => {
      const target = event.target
      if (!canSanitizeTarget(target)) return
      composing.delete(target)
      // Some WebKit/IME paths fire the final input while composition is still
      // marked, or before compositionend. Cleaning here after the composition
      // has committed covers both without fighting the IME mid-composition.
      if (sanitizeEditableElement(target)) {
        pendingNotify.add(target)
        // Fallback in case a compositionend listener stops propagation before
        // the bubble listener below can tell React the committed value changed.
        const notifyIfStillPending = () => {
          if (pendingNotify.delete(target)) dispatchInput(target)
        }
        const view = doc.defaultView
        if (view) {
          view.queueMicrotask(notifyIfStillPending)
        } else {
          queueMicrotask(notifyIfStillPending)
        }
      }
    }

    // Runs after React's root bubble listener for compositionend, so React has
    // finished its composition bookkeeping before we report the cleaned value
    // through a normal input event (native setter already bypassed the tracker).
    const onCompositionEndBubble = (event: Event) => {
      const target = event.target
      if (!canSanitizeTarget(target)) return
      if (!pendingNotify.delete(target)) return
      dispatchInput(target)
    }

    const listeners: Listener[] = [
      { type: 'input', handler: sanitizeFromEvent, options: { capture: true } },
      { type: 'change', handler: sanitizeFromEvent, options: { capture: true } },
      { type: 'compositionstart', handler: onCompositionStart, options: { capture: true } },
      { type: 'compositionend', handler: onCompositionEndCapture, options: { capture: true } },
      { type: 'compositionend', handler: onCompositionEndBubble, options: { capture: false } },
    ]

    const remove = () => {
      for (const listener of listeners) {
        doc.removeEventListener(listener.type, listener.handler, listener.options)
      }
    }

    for (const listener of listeners) {
      doc.addEventListener(listener.type, listener.handler, listener.options)
    }

    state = { refs: 0, composing, remove }
    installedDocs.set(doc, state)
  }

  state.refs += 1
  let released = false
  const currentState = state
  return () => {
    if (released) return
    released = true
    const current = installedDocs.get(doc)
    if (!current || current !== currentState) return
    current.refs -= 1
    if (current.refs <= 0) {
      current.remove()
      installedDocs.delete(doc)
    }
  }
}
