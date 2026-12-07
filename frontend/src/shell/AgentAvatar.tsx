import type { CSSProperties } from 'react'
import { avatarSrc } from './avatars'

/**
 * The small avatar beside an agent's name. A known id is a bundled portrait
 * (`anvil` is the product mark); anything else falls back to the first letter
 * of the name so an old row never shows a blank box.
 *
 * The box measures itself from `--avatar-size` rather than an inline width, so
 * a parent badge (the chat header, the agent list) can stretch it to fill
 * without a specificity fight.
 */
export default function AgentAvatar({
  avatar,
  name,
  size = 14,
  className = '',
  testId,
}: {
  avatar: string
  name: string
  size?: number
  className?: string
  testId?: string
}) {
  const src = avatarSrc(avatar)
  const style = { '--avatar-size': `${size}px` } as CSSProperties
  if (src) {
    return (
      <img
        src={src}
        className={`agent-avatar is-image ${className}`.trim()}
        style={style}
        data-testid={testId}
        alt=""
        aria-hidden="true"
      />
    )
  }
  return (
    <span className={`agent-avatar ${className}`.trim()} style={style} data-testid={testId} aria-hidden="true">
      {(name || 'A').slice(0, 1)}
    </span>
  )
}
