import { useEffect, useRef, useState } from 'react'
import { createPortal } from 'react-dom'
import { useI18n } from '../../i18n/LanguageProvider'
import { readClipboardText } from '../../host/clipboard'
import { copyText } from './copyText'
import {
  focusField,
  isPasswordField,
  readFieldValue,
  restoreFieldSelection,
  selectField,
  writeFieldValue,
  type EditableTextField,
} from '../../shell/editableText'

/** What the global editor menu recorded when its context menu opened. */
export type TextContextMenuState = {
  x: number
  y: number
  selectionStart: number
  selectionEnd: number
  selectedText: string
  value: string
  disabled: boolean
  readOnly: boolean
  /** The field the menu was opened on; kept so clicks on the portal still edit it. */
  field?: EditableTextField
}

type ClipboardState =
  | { status: 'pending' }
  | { status: 'empty' }
  | { status: 'text'; text: string }
  | { status: 'unavailable'; host: boolean }

const MENU_WIDTH = 188
const MENU_HEIGHT = 232
const VIEWPORT_MARGIN = 8

function clamp(value: number, min: number, max: number): number {
  return Math.max(min, Math.min(value, max))
}

/**
 * The right-click editing menu for a controlled text field.
 *
 * The shell swallows the native menu everywhere and `GlobalTextContextMenu`
 * supplies these editing commands for every textarea, text-like input and
 * contenteditable. Every edit goes through the field's native value setter plus
 * an `input` event, which keeps React's controlled state, the composer's
 * control-character sanitizing and mention refresh intact.
 */
export function TextContextMenu({
  menu,
  fieldRef,
  onClose,
  onNotice,
  testId = 'chat-composer-menu',
}: {
  menu: TextContextMenuState | null
  /** Kept for callers that hold a ref; the global menu records `menu.field`. */
  fieldRef?: { readonly current: EditableTextField | null }
  onClose: () => void
  onNotice?: (message: string) => void
  testId?: string
}) {
  const { t } = useI18n()
  const menuRef = useRef<HTMLDivElement>(null)
  const [clipboard, setClipboard] = useState<ClipboardState>({ status: 'pending' })

  const fieldOf = (): EditableTextField | null => menu?.field ?? fieldRef?.current ?? null

  const restoreFocus = () => {
    const field = fieldOf()
    if (!field || !menu) return
    focusField(field)
    restoreFieldSelection(field, menu.selectionStart, menu.selectionEnd)
  }

  // Keep the field focused and its selection intact while the menu is open.
  useEffect(() => {
    if (!menu) return
    const field = menu.field ?? fieldRef?.current
    if (!field) return
    focusField(field)
    restoreFieldSelection(field, menu.selectionStart, menu.selectionEnd)
  }, [menu, fieldRef])

  // Read the clipboard when the menu opens. Under Tauri that goes through the
  // host's native OS clipboard, never `navigator.clipboard.readText()`: WKWebView
  // answers the Web Clipboard read with a system "Paste" authorization bubble.
  // A failed read is not an empty clipboard: the paste item stays clickable and
  // retries on activation.
  useEffect(() => {
    if (!menu) return
    let cancelled = false
    setClipboard({ status: 'pending' })
    const read = async () => {
      const result = await readClipboardText()
      if (cancelled) return
      if (!result.ok) {
        setClipboard({ status: 'unavailable', host: result.host })
        return
      }
      setClipboard(result.text ? { status: 'text', text: result.text } : { status: 'empty' })
    }
    void read()
    return () => {
      cancelled = true
    }
  }, [menu])

  useEffect(() => {
    if (!menu) return
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return
      event.preventDefault()
      restoreFocus()
      onClose()
    }
    const onPointer = (event: MouseEvent) => {
      if (menuRef.current?.contains(event.target as Node)) return
      onClose()
    }
    document.addEventListener('mousedown', onPointer, true)
    document.addEventListener('keydown', onKey)
    document.addEventListener('scroll', onClose, true)
    window.addEventListener('blur', onClose)
    window.addEventListener('resize', onClose)
    return () => {
      document.removeEventListener('mousedown', onPointer, true)
      document.removeEventListener('keydown', onKey)
      document.removeEventListener('scroll', onClose, true)
      window.removeEventListener('blur', onClose)
      window.removeEventListener('resize', onClose)
    }
    // restoreFocus reads the current menu; re-subscribing when it changes is fine.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [menu, onClose])

  if (!menu) return null

  const activeField = fieldOf()
  const secret = activeField ? isPasswordField(activeField) : false
  const selectionEmpty = menu.selectedText.length === 0
  const cutDisabled = selectionEmpty || menu.disabled || menu.readOnly || secret
  const copyDisabled = selectionEmpty || secret
  const pasteDisabled = menu.disabled || menu.readOnly || clipboard.status === 'empty'
  const deleteDisabled = selectionEmpty || menu.disabled || menu.readOnly
  const selectAllDisabled = menu.value.length === 0 || menu.disabled

  const left = Math.max(
    VIEWPORT_MARGIN,
    Math.min(menu.x, window.innerWidth - MENU_WIDTH - VIEWPORT_MARGIN),
  )
  const top = Math.max(
    VIEWPORT_MARGIN,
    Math.min(menu.y, window.innerHeight - MENU_HEIGHT - VIEWPORT_MARGIN),
  )

  const deleteSelection = () => {
    const field = fieldOf()
    if (!field || menu.disabled || menu.readOnly) return
    const value = readFieldValue(field)
    const start = clamp(menu.selectionStart, 0, value.length)
    const end = clamp(menu.selectionEnd, start, value.length)
    if (start === end) return
    writeFieldValue(field, value.slice(0, start) + value.slice(end), start)
  }

  const insertText = (raw: string) => {
    const field = fieldOf()
    if (!field || menu.disabled || menu.readOnly) return
    const value = readFieldValue(field)
    const start = clamp(menu.selectionStart, 0, value.length)
    const end = clamp(menu.selectionEnd, start, value.length)
    const next = value.slice(0, start) + raw + value.slice(end)
    writeFieldValue(field, next, start + raw.length)
  }

  const copy = async () => {
    if (copyDisabled) return
    const ok = await copyText(menu.selectedText)
    onNotice?.(ok ? t('chat.selection.copied') : t('chat.composer.menu.copyFailed'))
    restoreFocus()
    onClose()
  }

  const cut = async () => {
    if (cutDisabled) return
    const ok = await copyText(menu.selectedText)
    if (!ok) {
      onNotice?.(t('chat.composer.menu.copyFailed'))
      restoreFocus()
      onClose()
      return
    }
    deleteSelection()
    onClose()
  }

  const paste = async () => {
    if (pasteDisabled) return
    let text: string | null = clipboard.status === 'text' ? clipboard.text : null
    let host = clipboard.status === 'unavailable' ? clipboard.host : false
    if (text === null) {
      const result = await readClipboardText()
      if (result.ok) {
        text = result.text
      } else {
        host = result.host
      }
    }
    if (text !== null) {
      if (!text) {
        onNotice?.(t('chat.composer.menu.pasteFailed'))
        restoreFocus()
        onClose()
        return
      }
      insertText(text)
      onClose()
      return
    }
    // Under Tauri the read already used the native OS clipboard. Never fall back
    // to `document.execCommand('paste')` there: it would reopen the system Paste
    // authorization bubble the host path exists to avoid.
    if (host) {
      onNotice?.(t('chat.composer.menu.pasteFailed'))
      restoreFocus()
      onClose()
      return
    }
    // Browser-only fallback when the async read failed or is unavailable: try
    // the legacy paste command, and if that is refused too, say so instead of
    // closing silently.
    let ok = false
    try {
      ok = typeof document.execCommand === 'function' && document.execCommand('paste')
    } catch {
      ok = false
    }
    if (!ok) onNotice?.(t('chat.composer.menu.pasteFailed'))
    restoreFocus()
    onClose()
  }

  const selectAll = () => {
    if (selectAllDisabled) return
    const field = fieldOf()
    if (!field) return
    selectField(field)
    onClose()
  }

  return createPortal(
    <div
      ref={menuRef}
      className="chat-file-menu chat-composer-menu"
      role="menu"
      data-testid={testId}
      style={{ left, top }}
    >
      <button
        type="button"
        role="menuitem"
        data-testid={`${testId}-cut`}
        disabled={cutDisabled}
        onClick={() => void cut()}
      >
        {t('chat.composer.menu.cut')}
      </button>
      <button
        type="button"
        role="menuitem"
        data-testid={`${testId}-copy`}
        disabled={copyDisabled}
        onClick={() => void copy()}
      >
        {t('chat.composer.menu.copy')}
      </button>
      <button
        type="button"
        role="menuitem"
        data-testid={`${testId}-paste`}
        disabled={pasteDisabled}
        onClick={() => void paste()}
      >
        {t('chat.composer.menu.paste')}
      </button>
      <button
        type="button"
        role="menuitem"
        data-testid={`${testId}-delete`}
        disabled={deleteDisabled}
        onClick={() => {
          deleteSelection()
          onClose()
        }}
      >
        {t('chat.composer.menu.delete')}
      </button>
      <button
        type="button"
        role="menuitem"
        data-testid={`${testId}-select-all`}
        disabled={selectAllDisabled}
        onClick={selectAll}
      >
        {t('chat.composer.menu.selectAll')}
      </button>
    </div>,
    document.body,
  )
}
