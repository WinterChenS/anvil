// The per-message context menu for Super Bot bubbles.
//
// A message can be answered, copied (in full or just its selected text) and
// downloaded when its anchored task produced a file-class attachment. Reactions
// are local UI memory only: they live in localStorage and never call the host.

import { useEffect, useRef, useState } from 'react'
import { createPortal } from 'react-dom'
import { useI18n } from '../../i18n/LanguageProvider'
import type { Language } from '../../i18n/catalogue'
import Icon from '../../shell/Icon'
import { copyText } from '../chat/copyText'
import type { SuperbotFileAttachment } from './client'

export const SUPERBOT_REACTIONS_KEY = 'anvil.superbot.reactions'

export const BASE_REACTION_EMOJIS = ['👍', '❤️', '😂', '😮', '😢', '🙏'] as const
export const EXTRA_REACTION_EMOJIS = ['👀', '🎉', '🔥', '💯', '🤔', '🙌'] as const

export type MessageMenuRole = 'user' | 'assistant' | 'followup'

export interface MessageMenuTarget {
  messageId: string
  role: MessageMenuRole
  text: string
  /** Unix milliseconds. */
  at: number
  x: number
  y: number
  /** Non-empty text currently selected inside this message, if any. */
  selectedText: string
  /** File-class attachments anchored to this bot reply. */
  downloads: SuperbotFileAttachment[]
}

export type ReactionMap = Record<string, string[]>

/** Read the local reaction map defensively; malformed storage is ignored. */
export function readSuperbotReactions(): ReactionMap {
  try {
    const raw = window.localStorage.getItem(SUPERBOT_REACTIONS_KEY)
    if (!raw) return {}
    const parsed: unknown = JSON.parse(raw)
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return {}
    const next: ReactionMap = {}
    for (const [messageId, value] of Object.entries(parsed as Record<string, unknown>)) {
      if (!messageId || !Array.isArray(value)) continue
      const emojis = value.filter(
        (emoji): emoji is string => typeof emoji === 'string' && emoji.length > 0,
      )
      if (emojis.length > 0) next[messageId] = [...new Set(emojis)]
    }
    return next
  } catch {
    return {}
  }
}

export function writeSuperbotReactions(reactions: ReactionMap): void {
  try {
    window.localStorage.setItem(SUPERBOT_REACTIONS_KEY, JSON.stringify(reactions))
  } catch {
    /* reactions simply do not persist without storage */
  }
}

function menuTimestamp(at: number, language: Language, today: string): string {
  const date = new Date(at)
  if (Number.isNaN(date.getTime())) return ''
  const clock = date.toLocaleTimeString(language, { hour: '2-digit', minute: '2-digit' })
  const now = new Date()
  const sameDay =
    date.getFullYear() === now.getFullYear() &&
    date.getMonth() === now.getMonth() &&
    date.getDate() === now.getDate()
  if (sameDay) return `${today} ${clock}`
  const day = date.toLocaleDateString(language, {
    year: 'numeric',
    month: 'short',
    day: 'numeric',
  })
  return `${day} ${clock}`
}

const MENU_WIDTH = 252
const MENU_HEIGHT = 380
const VIEWPORT_MARGIN = 8

export function MessageMenu({
  target,
  reactionEmojis,
  onClose,
  onNotice,
  onReply,
  onDownload,
  onToggleReaction,
}: {
  target: MessageMenuTarget
  reactionEmojis: string[]
  onClose: () => void
  onNotice: (message: string) => void
  onReply: (target: MessageMenuTarget) => void
  onDownload: (attachment: SuperbotFileAttachment) => void
  onToggleReaction: (messageId: string, emoji: string) => void
}) {
  const { t, language } = useI18n()
  const menuRef = useRef<HTMLDivElement>(null)
  const [extrasOpen, setExtrasOpen] = useState(false)

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return
      event.preventDefault()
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
  }, [onClose])

  const left = Math.max(
    VIEWPORT_MARGIN,
    Math.min(target.x, window.innerWidth - MENU_WIDTH - VIEWPORT_MARGIN),
  )
  const top = Math.max(
    VIEWPORT_MARGIN,
    Math.min(target.y, window.innerHeight - MENU_HEIGHT - VIEWPORT_MARGIN),
  )
  const reactionsAllowed = target.role !== 'user'
  const stamp = menuTimestamp(target.at, language, t('superbot.menu.today'))

  const copy = (value: string) => {
    void copyText(value).then((ok) => {
      onNotice(ok ? t('superbot.copy.done') : t('superbot.copy.failed'))
      onClose()
    })
  }

  const emojiButton = (emoji: string, index: number) => (
    <button
      key={emoji}
      type="button"
      role="menuitem"
      className={`sb-msg-menu-emoji${reactionEmojis.includes(emoji) ? ' is-active' : ''}`}
      data-testid={`superbot-menu-reaction-${index}`}
      aria-label={t('superbot.menu.react', { emoji })}
      aria-pressed={reactionEmojis.includes(emoji)}
      onClick={() => onToggleReaction(target.messageId, emoji)}
    >
      {emoji}
    </button>
  )

  return createPortal(
    <div
      ref={menuRef}
      className="sb-msg-menu"
      role="menu"
      aria-label={t('superbot.menu.label')}
      data-testid="superbot-message-menu"
      data-message-id={target.messageId}
      style={{ left, top }}
    >
      {stamp ? (
        <time className="sb-msg-menu-time" data-testid="superbot-menu-time">
          {stamp}
        </time>
      ) : null}
      {reactionsAllowed ? (
        <div className="sb-msg-menu-reactions">
          <div className="sb-msg-menu-reaction-row" role="group" aria-label={t('superbot.menu.reactions')}>
            {BASE_REACTION_EMOJIS.map((emoji, index) => emojiButton(emoji, index))}
            <button
              type="button"
              role="menuitem"
              className="sb-msg-menu-emoji is-more"
              data-testid="superbot-menu-reaction-more"
              aria-label={t('superbot.menu.moreReactions')}
              aria-expanded={extrasOpen}
              onClick={() => setExtrasOpen((open) => !open)}
            >
              +
            </button>
          </div>
          {extrasOpen ? (
            <div
              className="sb-msg-menu-reaction-row is-extra"
              data-testid="superbot-menu-reaction-extras"
            >
              {EXTRA_REACTION_EMOJIS.map((emoji, index) =>
                emojiButton(emoji, BASE_REACTION_EMOJIS.length + index),
              )}
            </div>
          ) : null}
        </div>
      ) : null}
      <div className="sb-msg-menu-items">
        {target.downloads.map((attachment, index) => (
          <button
            key={`${attachment.path}:${index}`}
            type="button"
            role="menuitem"
            className="sb-msg-menu-item"
            data-testid={`superbot-menu-download-${index}`}
            onClick={() => {
              onDownload(attachment)
              onClose()
            }}
          >
            <Icon name="download" size={14} />
            <span className="sb-msg-menu-item-label">
              {t('superbot.attachment.download', { name: attachment.name })}
            </span>
          </button>
        ))}
        <button
          type="button"
          role="menuitem"
          className="sb-msg-menu-item"
          data-testid="superbot-menu-reply"
          onClick={() => {
            onReply(target)
            onClose()
          }}
        >
          <Icon name="message" size={14} />
          <span className="sb-msg-menu-item-label">{t('superbot.menu.reply')}</span>
        </button>
        <button
          type="button"
          role="menuitem"
          className="sb-msg-menu-item"
          data-testid="superbot-menu-copy"
          onClick={() => copy(target.text)}
        >
          <Icon name="copy" size={14} />
          <span className="sb-msg-menu-item-label">{t('superbot.menu.copy')}</span>
        </button>
        {target.selectedText ? (
          <button
            type="button"
            role="menuitem"
            className="sb-msg-menu-item"
            data-testid="superbot-menu-copy-selection"
            onClick={() => copy(target.selectedText)}
          >
            <Icon name="copy" size={14} />
            <span className="sb-msg-menu-item-label">{t('superbot.menu.copySelection')}</span>
          </button>
        ) : null}
      </div>
    </div>,
    document.body,
  )
}
