import { useEffect, useRef } from 'react'
import { createPortal } from 'react-dom'
import { useI18n } from '../../i18n/LanguageProvider'
import { copyText } from './copyText'

/** The small menu for text selected inside a transcript. */
export function SelectionMenu({
  text,
  x,
  y,
  onAdd,
  onClose,
  onNotice,
}: {
  text: string
  x: number
  y: number
  onAdd: (text: string) => void
  onClose: () => void
  onNotice: (message: string) => void
}) {
  const { t } = useI18n()
  const menuRef = useRef<HTMLDivElement>(null)

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key === 'Escape') onClose()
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
  }, [onClose])

  const copy = () => {
    void copyText(text).then((ok) => {
      onClose()
      onNotice(ok ? t('chat.selection.copied') : t('chat.selection.failed'))
    })
  }

  return createPortal(
    <div
      ref={menuRef}
      className="chat-file-menu chat-selection-menu"
      role="menu"
      data-testid="chat-selection-menu"
      style={{ left: Math.max(8, Math.min(x, window.innerWidth - 188)), top: Math.max(8, Math.min(y, window.innerHeight - 92)) }}
    >
      <button type="button" role="menuitem" data-testid="chat-selection-copy" onClick={copy}>
        {t('chat.selection.copy')}
      </button>
      <button
        type="button"
        role="menuitem"
        data-testid="chat-selection-add"
        onClick={() => {
          onAdd(text)
          onClose()
        }}
      >
        {t('chat.selection.add')}
      </button>
    </div>,
    document.body,
  )
}
