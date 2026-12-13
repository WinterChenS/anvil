// The capture summary beside the orb — measured, not assumed.
//
// The two facts a reader needs before pressing start (which mode, which
// microphone) sit on the console next to the gear. That box is absolutely
// positioned inside a 108px orb with a fixed `right` offset; with no width of
// its own the browser sizes it by the room left of that offset, which is
// negative, so it collapsed to one glyph — in the DOM, invisible on the real
// screen, and measured at 14px wide in the running window. These assertions
// hold the geometry that makes it readable, and the breakpoint that keeps it on
// screen at 880×600.

import { readFileSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { describe, expect, it } from 'vitest'

const css = readFileSync(join(resolve(process.cwd(), 'src', 'pages', 'meetings'), 'meetings.css'), 'utf8')

/** Declarations of the first rule whose selector list names this class. */
function ruleFor(className: string, source = css): string {
  const match = source.match(new RegExp(`\\.${className}(?![\\w-])[^{}]*\\{([^}]*)\\}`))
  if (!match) throw new Error(`no rule for .${className}`)
  return match[1]
}

/** A `right: calc(50% + Npx)` offset, in pixels. */
function rightOffset(className: string): number {
  const match = ruleFor(className).match(/right:\s*calc\(50%\s*\+\s*(\d+)px\)/)
  if (!match) throw new Error(`.${className} has no fixed right offset`)
  return Number(match[1])
}

const px = (declarations: string, property: string): number | null => {
  const match = declarations.match(new RegExp(`(?:^|[;\\s])${property}:\\s*(\\d+)px`))
  return match ? Number(match[1]) : null
}

/** The orb the gear, the knob and the summary are positioned against. */
const ORB_WIDTH = 108
const KNOB = 54
/** The console width the summary was measured in (min(560px, 100%)). */
const CONSOLE = 560

describe('the capture summary beside the gear', () => {
  it('states its own width instead of collapsing into the offset', () => {
    const summary = ruleFor('mtg-orb-capture')
    // Width, not max-width: a max-width leaves the over-constrained box at its
    // minimum content width. Anything under 80px cannot hold two readable lines.
    expect(px(summary, 'width')).not.toBeNull()
    expect(px(summary, 'width')!).toBeGreaterThan(80)
    expect(px(summary, 'width')!).toBe(150)
    expect(px(summary, 'max-width')).toBeNull()
  })

  it('sits clear of both the gear and the knob', () => {
    const summary = rightOffset('mtg-orb-capture')
    const gear = rightOffset('mtg-orb-gear')
    const gearWidth = px(ruleFor('mtg-orb-gear'), 'width')!
    const summaryWidth = px(ruleFor('mtg-orb-capture'), 'width')!

    const gearLeft = ORB_WIDTH - (ORB_WIDTH / 2 + gear) - gearWidth
    const summaryRight = ORB_WIDTH - (ORB_WIDTH / 2 + summary)
    const summaryLeft = summaryRight - summaryWidth

    // A visible gap to the gear: two controls, not one.
    expect(gearLeft - summaryRight).toBeGreaterThanOrEqual(4)
    // Clear of the round button in the middle.
    expect(summaryRight).toBeLessThan(ORB_WIDTH / 2 - KNOB / 2)
    // At 880×600 the console is 560px wide and centred, so this left edge is
    // 46px inside the bar rather than off the page.
    expect((CONSOLE - ORB_WIDTH) / 2 + summaryLeft).toBeGreaterThan(0)
  })

  it('keeps each line on one row and cuts it with an ellipsis', () => {
    const line = ruleFor('mtg-orb-capture-device')
    expect(line).toContain('white-space: nowrap')
    expect(line).toContain('text-overflow: ellipsis')
    expect(line).toContain('overflow: hidden')
    // Two rows: the mode, then the device under it.
    expect(ruleFor('mtg-orb-capture')).toContain('display: grid')
  })

  it('is still on screen at 880×600 and only hides in the compact layout', () => {
    const hiding = [...css.matchAll(/@media \(max-width: (\d+)px\)\s*\{([\s\S]*?)\n\}/g)]
      .filter((match) => /\.mtg-orb-capture\s*\{[^}]*display:\s*none/.test(match[2]))
      .map((match) => Number(match[1]))
    // The screen the fix was measured on, and the narrow window beside it: a
    // rule that hides the summary at or above either width would put it back out
    // of sight.
    expect(hiding.length).toBeGreaterThan(0)
    for (const width of hiding) {
      expect(width).toBeLessThan(880)
      expect(width).toBeLessThanOrEqual(620)
    }
  })
})
