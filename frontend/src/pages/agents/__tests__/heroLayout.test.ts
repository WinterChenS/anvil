// The bot card's geometry and the rhythm of its form.
//
// Two things went wrong here in the running window and cannot be seen in jsdom:
// the summary chips read as one clipped line under the name (permission included,
// so the bound on the bot's powers was the least legible thing on the card), and
// the basic form had no vertical rhythm at all — `.agents-panel` carried only
// padding, so a field's label sat exactly on the previous field's hint. These
// assertions hold the rules that fixed both, and the one rule that keeps the
// save button from resizing while it is in flight.

import { readFileSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { describe, expect, it } from 'vitest'

const css = readFileSync(join(resolve(process.cwd(), 'src', 'pages', 'agents'), 'agents.css'), 'utf8')

/** The first rule whose selector list names this class (or attribute). */
function ruleFor(selector: string): string {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
  const match = css.match(new RegExp(`${escaped}(?![\\w-])[^{}]*\\{([^}]*)\\}`))
  if (!match) throw new Error(`no rule for ${selector}`)
  return match[1]
}

const px = (declarations: string, property: string): number | null => {
  const match = declarations.match(new RegExp(`(?:^|[;\\s])${property}:\\s*(\\d+)px`))
  return match ? Number(match[1]) : null
}

describe('the bot card', () => {
  it('lets the name and the summary wrap instead of clipping them', () => {
    expect(ruleFor('.agents-hero')).toContain('flex-wrap: wrap')
    // The name keeps a floor: below it the whole block wraps under the avatar.
    expect(ruleFor('.agents-hero-main')).toMatch(/flex:\s*1 1 \d+px/)
    const chips = ruleFor('.agents-chips')
    expect(chips).toContain('flex-wrap: wrap')
    expect(chips).toContain('row-gap')
  })

  it('keeps the permission readable at the same weight as the facts beside it', () => {
    const permission = ruleFor(".agents-chip[data-kind='permission']")
    // Not another grey chip: its own border, its own surface, heavier type.
    expect(permission).toContain('border-color')
    expect(permission).toContain('background')
    expect(permission).toMatch(/font-weight:\s*6\d\d/)
    expect(permission).not.toContain('var(--muted)')
    // The base chip must not be so small that a permission level is a caption.
    expect(ruleFor('.agents-chip')).toContain('font-size: var(--text-xs)')
  })

  it('keeps the actions on the right edge and the save button a fixed width', () => {
    const actions = ruleFor('.agents-hero-actions')
    expect(actions).toContain('flex-wrap: wrap')
    expect(actions).toContain('margin-left: auto')
    // "保存" → "保存中…" while the request is in flight; the row must not move
    // under the pointer that pressed it.
    expect(px(ruleFor(".agents-hero-actions [data-testid='agent-save']"), 'min-width')).toBe(68)
  })
})

describe('the basic form', () => {
  it('puts the label 6px above its field and the hint 4px below it', () => {
    expect(px(ruleFor('.agents-field > span'), 'margin-bottom')).toBe(6)
    expect(px(ruleFor('.agents-field small'), 'margin-top')).toBe(4)
    // No uniform gap: it cannot say 6 above and 4 below at once.
    expect(ruleFor('.agents-field')).toMatch(/gap:\s*0/)
  })

  it('puts 16px between one field and the next', () => {
    expect(ruleFor('.agents-panel')).toContain('gap: var(--space-8)')
    const grid = ruleFor('.agents-form-grid')
    // Row gap between stacked fields, column gap between the two columns.
    expect(grid).toMatch(/gap:\s*var\(--space-8\) var\(--space-6\)/)
  })
})
