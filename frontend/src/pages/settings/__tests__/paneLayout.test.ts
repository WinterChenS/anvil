// The settings pane's columns.
//
// Title, description and the control on the right have to stay in one column at
// any width: a field name squeezed to one character beside a fixed-width select
// is unreadable, and `.msg-row-title` used to be a flex row that could hold a
// second fact (the model's readiness pill), so what looked like a label was two
// different things stacked side by side. These assertions hold the layout rules
// and the three tones of the result bar.

import { readFileSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { describe, expect, it } from 'vitest'

const dir = join(resolve(process.cwd(), 'src', 'pages', 'settings'))
const settingsCss = readFileSync(join(dir, 'settings.css'), 'utf8')
const meetingsCss = readFileSync(join(dir, 'meetingsSettings.css'), 'utf8')

/** The first rule whose selector list names this selector. */
function ruleFor(source: string, selector: string): string {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
  const match = source.match(new RegExp(`${escaped}(?![\\w-])[^{}]*\\{([^}]*)\\}`))
  if (!match) throw new Error(`no rule for ${selector}`)
  return match[1]
}

describe('the meeting settings rows', () => {
  it('wraps the control under the words instead of squeezing them', () => {
    const row = ruleFor(meetingsCss, '.msg-row')
    expect(row).toContain('flex-wrap: wrap')
    // A floor for the text column: the control moves to its own line rather
    // than leaving a one-character label beside it.
    expect(ruleFor(meetingsCss, '.msg-row-main')).toMatch(/flex:\s*1 1 \d+px/)
    expect(ruleFor(meetingsCss, '.msg-row-control')).toContain('margin-left: auto')
    expect(ruleFor(meetingsCss, '.msg-card > header')).toContain('flex-wrap: wrap')
  })

  it('keeps the title to the field name and the explanation under it', () => {
    const title = ruleFor(meetingsCss, '.msg-row-title')
    // A flex container here is what let a state pill sit inside the label.
    expect(title).not.toContain('display: flex')
    expect(title).not.toContain('gap:')
    expect(ruleFor(meetingsCss, '.msg-row-sub')).toContain('color: var(--muted)')
  })
})

describe('the settings page columns', () => {
  it('wraps the page head, the rows and the card heads', () => {
    expect(ruleFor(settingsCss, '.st-page-head')).toContain('flex-wrap: wrap')
    expect(ruleFor(settingsCss, '.st-page-head > div:first-child')).toMatch(/flex:\s*1 1 \d+px/)
    expect(ruleFor(settingsCss, '.st-row')).toContain('flex-wrap: wrap')
    expect(ruleFor(settingsCss, '.st-row-main')).toMatch(/flex:\s*1 1 \d+px/)
    expect(ruleFor(settingsCss, '.st-row-control')).toContain('margin-left: auto')
    // The card head is shared with other pages, so the wrap is scoped to the
    // settings content column.
    expect(settingsCss).toContain('.st-content .card-head')
    expect(ruleFor(settingsCss, '.st-content .card-head')).toContain('flex-wrap: wrap')
  })

  it('gives a saved, a finished and a refused result different tones', () => {
    expect(ruleFor(settingsCss, '.st-notice-bar.is-ok')).toContain('--success-soft')
    expect(ruleFor(settingsCss, '.st-notice-bar.is-error')).toContain('--danger-soft')
  })

  it('pads the catalog panels inside the settings card', () => {
    const catalog = ruleFor(settingsCss, '.st-catalog')
    expect(catalog).toContain('flex-direction: column')
    expect(catalog).toContain('gap: var(--space-5)')
    expect(catalog).toContain('padding: var(--space-7) var(--space-8)')
    expect(ruleFor(settingsCss, '.st-catalog > .cat-import')).toContain('margin-top: 0')
  })
})
