import { readFileSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { describe, expect, it } from 'vitest'

const css = readFileSync(join(resolve(process.cwd(), 'src', 'pages', 'workbench'), 'workbench.css'), 'utf8')

describe('workbench responsive rules', () => {
  it('uses the prototype 4 → 2 → 1 stats grid', () => {
    expect(css).toMatch(/\.wb-stat-grid\s*\{[^}]*grid-template-columns:\s*repeat\(4,\s*minmax\(0,\s*1fr\)\)/s)
    expect(css).toMatch(/@media \(max-width: 900px\)\s*\{[\s\S]*?\.wb-stat-grid\s*\{[^}]*repeat\(2,\s*minmax\(0,\s*1fr\)\)/)
    expect(css).toMatch(/@media \(max-width: 620px\)\s*\{[\s\S]*?\.wb-stat-grid\s*\{[^}]*grid-template-columns:\s*minmax\(0,\s*1fr\)/)
  })

  it('keeps the 3:2 continue grid down to 880px and stacks it below', () => {
    expect(css).toMatch(/\.wb-next-grid\s*\{[^}]*grid-template-columns:\s*minmax\(0,\s*3fr\)\s*minmax\(0,\s*2fr\)/s)
    expect(css).toMatch(/@media \(max-width: 880px\)\s*\{[\s\S]*?\.wb-next-grid\s*\{[^}]*grid-template-columns:\s*minmax\(0,\s*1fr\)/)
  })

  it('has no fixed layout width above the compact 360px viewport', () => {
    for (const match of css.matchAll(/(?:^|[^-\w])(width|min-width):\s*(\d+)px/gm)) {
      expect(Number(match[2]), match[1]).toBeLessThanOrEqual(360)
    }
  })
})
