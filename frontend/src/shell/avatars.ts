/**
 * Agents' built-in avatars.
 *
 * The five rounded animal portraits are original artwork bundled by this
 * project under `public/avatars`, so a desktop install never needs the network
 * to draw a face. They replace the earlier Bottts bot set; `bot` and `bot-6`
 * from that set still resolve so an existing catalog keeps a face. `bot-6`
 * folds onto the last portrait because the fifth is all that remains.
 *
 * `anvil` is not artwork: the product signs with its own initial, exactly as it
 * did before agents had avatars. The app icon stays where it belongs — the
 * sidebar brand — and is never reused as a face.
 */
export const BOT_AVATARS = ['bot-1', 'bot-2', 'bot-3', 'bot-4', 'bot-5'] as const
export type BotAvatar = (typeof BOT_AVATARS)[number]

/**
 * Where an avatar's artwork lives, or null when the id is unknown (the product,
 * or a row saved before avatars existed), in which case the caller shows an
 * initial.
 *
 * `bot` was the id of an earlier single-avatar build; it now resolves to the
 * first of the five so an existing catalog does not lose its face. `bot-6` was
 * the last of the earlier six portraits and folds onto the final one.
 */
export function avatarSrc(avatar: string): string | null {
  if (avatar === 'bot') return '/avatars/bot-1.png'
  if (avatar === 'bot-6') return '/avatars/bot-5.png'
  if ((BOT_AVATARS as readonly string[]).includes(avatar)) return `/avatars/${avatar}.png`
  return null
}
