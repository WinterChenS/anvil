import { existsSync, statSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { describe, expect, it } from 'vitest'
import { BOT_AVATARS, avatarSrc } from '../avatars'

const avatarsDir = resolve(process.cwd(), 'public', 'avatars')

describe('built-in agent avatars', () => {
  it('maps the five built-in ids to the five bundled animal portraits', () => {
    expect(BOT_AVATARS).toEqual(['bot-1', 'bot-2', 'bot-3', 'bot-4', 'bot-5'])
    expect(BOT_AVATARS.map((id) => avatarSrc(id))).toEqual([
      '/avatars/bot-1.png',
      '/avatars/bot-2.png',
      '/avatars/bot-3.png',
      '/avatars/bot-4.png',
      '/avatars/bot-5.png',
    ])
  })

  it('keeps old catalog ids on a face instead of falling back to an initial', () => {
    expect(avatarSrc('bot')).toBe('/avatars/bot-1.png')
    expect(avatarSrc('bot-6')).toBe('/avatars/bot-5.png')
  })

  it('returns null for unknown and product ids so the caller draws an initial', () => {
    expect(avatarSrc('anvil')).toBeNull()
    expect(avatarSrc('bot-7')).toBeNull()
    expect(avatarSrc('')).toBeNull()
  })

  it('ships a real png file for every built-in id and no legacy svg', () => {
    for (const id of [...BOT_AVATARS, 'bot-6', 'bot']) {
      const src = avatarSrc(id)
      expect(src).not.toBeNull()
      const file = join(avatarsDir, src!.split('/').pop()!)
      expect(existsSync(file), file).toBe(true)
      expect(statSync(file).size, file).toBeGreaterThan(0)
    }
    for (let index = 1; index <= 6; index += 1) {
      expect(existsSync(join(avatarsDir, `bot-${index}.svg`))).toBe(false)
    }
  })
})
