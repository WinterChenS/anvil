/**
 * Agents' built-in avatars.
 *
 * The six bot portraits are Bottts artwork by Pablo Stanley (CC0 1.0), fetched
 * once and bundled under `public/avatars` so a desktop install never needs the
 * network to draw a face.
 *
 * `anvil` is not artwork: the product signs with its own initial, exactly as it
 * did before agents had avatars. The app icon stays where it belongs — the
 * sidebar brand — and is never reused as a face.
 */
export const BOT_AVATARS = ['bot-1', 'bot-2', 'bot-3', 'bot-4', 'bot-5', 'bot-6'] as const
export type BotAvatar = (typeof BOT_AVATARS)[number]

/**
 * Where an avatar's artwork lives, or null when the id is unknown (the product,
 * or a row saved before avatars existed), in which case the caller shows an
 * initial.
 *
 * `bot` was the id of an earlier single-avatar build; it now resolves to the
 * first of the six so an existing catalog does not lose its face.
 */
export function avatarSrc(avatar: string): string | null {
  if (avatar === 'bot') return '/avatars/bot-1.svg'
  if ((BOT_AVATARS as readonly string[]).includes(avatar)) return `/avatars/${avatar}.svg`
  return null
}
