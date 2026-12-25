import { useCallback, useEffect, useState } from 'react'
import { TextContextMenu, type TextContextMenuState } from '../pages/chat/TextContextMenu'
import {
  isFieldDisabled,
  isFieldReadOnly,
  readFieldSelection,
  readFieldValue,
  resolveEditableTextField,
} from './editableText'
import { notifyTextContextMenu } from './textContextMenuNotice'

/**
 * One editing context menu for every editable text field in the app.
 *
 * Mounted inside AppProviders so routes, dialogs, portals, tests that mount
 * `AppRoutes`, and the chat composer all share the same document listener. The
 * listener only claims `contextmenu` events whose target resolves to a text
 * input/textarea/contenteditable; non-input surfaces are left to the shell's
 * guard and their own custom menus.
 */
export function GlobalTextContextMenu() {
  const [menu, setMenu] = useState<TextContextMenuState | null>(null)

  const closeMenu = useCallback(() => setMenu(null), [])
  const onNotice = useCallback((message: string) => notifyTextContextMenu(message), [])

  useEffect(() => {
    const onContextMenu = (event: MouseEvent) => {
      const field = resolveEditableTextField(event.target)
      if (!field) return
      event.preventDefault()
      if (isFieldDisabled(field)) {
        setMenu(null)
        return
      }
      const value = readFieldValue(field)
      const { start, end } = readFieldSelection(field, value)
      setMenu({
        x: event.clientX,
        y: event.clientY,
        selectionStart: start,
        selectionEnd: end,
        selectedText: value.slice(start, end),
        value,
        disabled: false,
        readOnly: isFieldReadOnly(field),
        field,
      })
    }
    document.addEventListener('contextmenu', onContextMenu, true)
    return () => document.removeEventListener('contextmenu', onContextMenu, true)
  }, [])

  return <TextContextMenu menu={menu} onClose={closeMenu} onNotice={onNotice} />
}
