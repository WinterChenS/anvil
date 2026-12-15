// One file path from an answer, as something the reader can act on.
//
// Left click opens the preview when the pane can draw that family; the menu
// behind a right click is the reader's shortcut into the system — open the file
// in its own application, show it in the file manager, put the file or its path
// on the clipboard. An extension the pane cannot draw still gets the menu: the
// system's own application can show things this page never will.

import { useEffect, useRef, useState } from 'react'
import { createPortal } from 'react-dom'
import { invokeHost } from '../../host/tauri'
import { useI18n } from '../../i18n/LanguageProvider'
import { copyText } from './copyText'
import { fileNameOf, isPreviewablePath } from './fileLinks'

/** How long the menu shows the copy confirmation before dismissing itself. */
const COPIED_MS = 1400

export function FilePathLink({
  path,
  onPreview,
  onError,
}: {
  path: string
  /** Called for a click on a family the preview pane can draw. */
  onPreview?: (path: string) => void
  /**
   * The host refused one of the menu's actions. The page owns the notice
   * surface, so a failure is reported there rather than swallowed here.
   */
  onError?: (message: string) => void
}) {
  const { t } = useI18n()
  const [at, setAt] = useState<{ x: number; y: number } | null>(null)
  const [copied, setCopied] = useState(false)
  const menuRef = useRef<HTMLDivElement>(null)
  const timerRef = useRef<number | null>(null)

  const close = () => {
    setAt(null)
    setCopied(false)
  }

  useEffect(() => {
    if (!at) return undefined
    const onKey = (event: KeyboardEvent) => {
      if (event.key === 'Escape') close()
    }
    const onPointer = (event: MouseEvent) => {
      // The items live in this node; a press inside it is the item's own.
      if (menuRef.current?.contains(event.target as Node)) return
      close()
    }
    // A menu is anchored to a position on screen, not to the chip, so anything
    // that moves the chip — a scroll anywhere, a resize, the window losing
    // focus — would leave it pointing at the wrong place.
    document.addEventListener('mousedown', onPointer, true)
    document.addEventListener('keydown', onKey)
    document.addEventListener('scroll', close, true)
    window.addEventListener('blur', close)
    window.addEventListener('resize', close)
    return () => {
      document.removeEventListener('mousedown', onPointer, true)
      document.removeEventListener('keydown', onKey)
      document.removeEventListener('scroll', close, true)
      window.removeEventListener('blur', close)
      window.removeEventListener('resize', close)
    }
  }, [at])

  useEffect(
    () => () => {
      if (timerRef.current !== null) window.clearTimeout(timerRef.current)
    },
    [],
  )

  /** Ask the host for one action, and report a refusal where the reader can see it. */
  const act = (command: string) => {
    close()
    void invokeHost(command, { path }).catch(() => onError?.(t('chat.file.failed')))
  }

  const copyPath = () => {
    void copyText(path).then((ok) => {
      if (!ok) {
        close()
        onError?.(t('chat.file.failed'))
        return
      }
      setCopied(true)
      timerRef.current = window.setTimeout(close, COPIED_MS)
    })
  }

  return (
    <>
      <button
        type="button"
        className="chat-file-link"
        data-testid="chat-file-link"
        data-path={path}
        // The label is only the file name; the full path is the tooltip and the
        // datum every action uses.
        title={path}
        onClick={() => {
          if (isPreviewablePath(path)) onPreview?.(path)
        }}
        onContextMenu={(event) => {
          event.preventDefault()
          setCopied(false)
          setAt({ x: event.clientX, y: event.clientY })
        }}
      >
        {fileNameOf(path)}
      </button>
      {at
        ? // Outside the prose it decorates: a menu belongs to the window, not to
          // the paragraph, and a paragraph with a transform or a clip would
          // otherwise hold it.
          createPortal(
            <div
              ref={menuRef}
              className="chat-file-menu"
              role="menu"
              data-testid="chat-file-menu"
              style={{ left: at.x, top: at.y }}
            >
              <button
                type="button"
                role="menuitem"
                data-testid="chat-file-menu-open"
                onClick={() => act('path_open')}
              >
                {t('chat.file.open')}
              </button>
              <button
                type="button"
                role="menuitem"
                data-testid="chat-file-menu-reveal"
                onClick={() => act('path_reveal')}
              >
                {t('chat.file.reveal')}
              </button>
              <button
                type="button"
                role="menuitem"
                data-testid="chat-file-menu-copy"
                onClick={() => act('path_copy')}
              >
                {t('chat.file.copy')}
              </button>
              <button
                type="button"
                role="menuitem"
                data-testid="chat-file-menu-copy-path"
                onClick={copyPath}
              >
                {copied ? t('chat.file.copied') : t('chat.file.copyPath')}
              </button>
            </div>,
            document.body,
          )
        : null}
    </>
  )
}
