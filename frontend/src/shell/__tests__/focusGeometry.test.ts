import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { describe, expect, it } from 'vitest'

/**
 * Focus may add an outline; it must never add a shape.
 *
 * The global `:focus-visible` rule sits after every component sheet and has the
 * same specificity, so any declaration in it wins over the element's own. A
 * `border-radius` there turned a 46px round play button into a square and
 * changed every card, field and nav row while it was focused. jsdom cannot
 * compute a cascade, so the rule is checked as source text — the computed
 * values were verified separately in a real browser.
 */
const baseCss = readFileSync(resolve(process.cwd(), 'src/design/base.css'), 'utf8')
const chatCss = readFileSync(resolve(process.cwd(), 'src/pages/chat/chat.css'), 'utf8')
const shellCss = readFileSync(resolve(process.cwd(), 'src/shell/shell.css'), 'utf8')
const meetingsCss = readFileSync(resolve(process.cwd(), 'src/pages/meetings/meetings.css'), 'utf8')

function block(css: string, selector: string): string {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
  return new RegExp(`${escaped}\\s*\\{([^}]*)\\}`).exec(css.replace(/\/\*[\s\S]*?\*\//g, ''))?.[1] ?? ''
}

describe('focus does not change geometry', () => {
  it('keeps the global focus ring free of border-radius', () => {
    const rule = block(baseCss, ':focus-visible')
    // A rule without an outline would silently remove the ring instead of
    // fixing the shape; both halves are part of the contract.
    expect(rule).toContain('outline: 2px solid var(--accent)')
    expect(rule).toContain('outline-offset: 2px')
    expect(rule).not.toContain('border-radius')
  })

  it('leaves the explicit radius on the minimap bar alone', () => {
    // This one is deliberate: the bar button is a 26px hit area with no shape
    // of its own, so its focus ring needs a corner. It must keep it.
    const rule = block(chatCss, '.chat-minimap-item:focus-visible')
    expect(rule).toContain('border-radius: var(--r-xs)')
  })

  it('keeps the shapes the components declare', () => {
    // The six kinds of element the focus regression was measured on, in their
    // own sheets: a round control, a card, a button, a field, a nav row and a
    // list row. None of them may be redefined by the focus rule.
    expect(block(meetingsCss, '.mtg-play')).toContain('border-radius: 50%')
    expect(block(meetingsCss, '.mtg-section')).toContain('border-radius: var(--r-lg)')
    expect(block(chatCss, '.chat-btn')).toContain('border-radius: var(--r-sm)')
    expect(block(chatCss, '.chat-browser-input')).toContain('border-radius: var(--r-sm)')
    expect(block(shellCss, '.nav-item')).toContain('border-radius: var(--r-sm)')
    expect(block(chatCss, '.chat-history-item')).toContain('border-radius: var(--r-sm)')
  })
})
