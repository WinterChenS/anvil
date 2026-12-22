import { useEffect, useRef, useState } from 'react'
import { createPortal } from 'react-dom'
import { invokeHost } from '../../host/tauri'
import { useI18n } from '../../i18n/LanguageProvider'
import { copyText } from './copyText'

/** How long the menu shows the copy confirmation before dismissing itself. */
const COPIED_MS = 1400

/**
 * The shared right-click menu for a file path.
 *
 * Inline path chips, output artifact chips and the history file rows all open
 * this one menu, so "open with default app", "reveal", "copy file" and "copy
 * path" mean the same four things wherever the reader finds a path.
 */
export function PathActionMenu({
  path,
  x,
  y,
  onClose,
  onError,
  testId = 'chat-file-menu',
}: {
  path: string
  x: number
  y: number
  onClose: () => void
  onError?: (message: string) => void
  testId?: string
}) {
  const { t } = useI18n()
  const [copied, setCopied] = useState(false)
  const menuRef = useRef<HTMLDivElement>(null)
  const timerRef = useRef<number | null>(null)

  useEffect(() => {
    setCopied(false)
  }, [path, x, y])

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

  useEffect(
    () => () => {
      if (timerRef.current !== null) window.clearTimeout(timerRef.current)
    },
    [],
  )

  const act = (command: string) => {
    onClose()
    void invokeHost(command, { path }).catch(() => onError?.(t('chat.file.failed')))
  }

  const copyPath = () => {
    void copyText(path).then((ok) => {
      if (!ok) {
        onClose()
        onError?.(t('chat.file.failed'))
        return
      }
      setCopied(true)
      timerRef.current = window.setTimeout(onClose, COPIED_MS)
    })
  }

  return createPortal(
    <div
      ref={menuRef}
      className="chat-file-menu"
      role="menu"
      data-testid={testId}
      style={{ left: x, top: y }}
    >
      <button
        type="button"
        role="menuitem"
        data-testid={`${testId}-open`}
        onClick={() => act('path_open')}
      >
        {t('chat.file.open')}
      </button>
      <button
        type="button"
        role="menuitem"
        data-testid={`${testId}-reveal`}
        onClick={() => act('path_reveal')}
      >
        {t('chat.file.reveal')}
      </button>
      <button
        type="button"
        role="menuitem"
        data-testid={`${testId}-copy`}
        onClick={() => act('path_copy')}
      >
        {t('chat.file.copy')}
      </button>
      <button
        type="button"
        role="menuitem"
        data-testid={`${testId}-copy-path`}
        onClick={copyPath}
      >
        {copied ? t('chat.file.copied') : t('chat.file.copyPath')}
      </button>
    </div>,
    document.body,
  )
}
