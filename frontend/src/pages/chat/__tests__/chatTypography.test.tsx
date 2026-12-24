import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { describe, expect, it } from 'vitest'

/**
 * jsdom has no cascade, and Vitest stubs `*.css` imports, so a rendered element
 * cannot be measured here. The stylesheet is read as text instead and the
 * declarations that would win for a given element are resolved by hand:
 * specificity first, then source order, with `var(--token)` expanded from
 * `tokens.css`. That makes the assertions below fail on the old values rather
 * than on a copied snapshot of the file.
 */

const chatCss = readFileSync(resolve(process.cwd(), 'src/pages/chat/chat.css'), 'utf8')
const tokensCss = readFileSync(resolve(process.cwd(), 'src/design/tokens.css'), 'utf8')

type ElementPath = {
  tag: string
  classes: string[]
  /** Only marked where a `:first-child`/`:last-child` rule could match. */
  first?: boolean
  last?: boolean
}

type Declaration = { prop: string; value: string; important: boolean }

/** `calc(var(--space-7) + 10px)` is one value, not three. */
function splitValues(value: string): string[] {
  const parts: string[] = []
  let depth = 0
  let current = ''
  for (const char of value) {
    if (char === '(') depth += 1
    else if (char === ')') depth -= 1
    if (/\s/.test(char) && depth === 0) {
      if (current) parts.push(current)
      current = ''
      continue
    }
    current += char
  }
  if (current) parts.push(current)
  return parts
}

/** `margin`/`padding` shorthands, expanded so longhands from other rules can win. */
function expandShorthand(prop: string, value: string, important = false): Declaration[] {
  // Logical and physical sides are the same longhand in a left-to-right,
  // horizontal-writing-mode element, which is the only case measured here.
  const alias: Record<string, string> = {
    'margin-block-start': 'margin-top',
    'margin-block-end': 'margin-bottom',
    'margin-inline-start': 'margin-left',
    'margin-inline-end': 'margin-right',
    'padding-block-start': 'padding-top',
    'padding-block-end': 'padding-bottom',
    'padding-inline-start': 'padding-left',
    'padding-inline-end': 'padding-right',
  }
  const sides = (names: string[], parts: string[]) => {
    const [top, right = top, bottom = top, left = right] = parts
    return names.map((name, index) => ({
      prop: name,
      value: [top, right, bottom, left][index],
      important,
    }))
  }
  const parts = splitValues(value)
  if (prop === 'margin' || prop === 'padding') {
    return sides(
      ['top', 'right', 'bottom', 'left'].map((side) => `${prop}-${side}`),
      parts,
    )
  }
  if (prop === 'margin-block' || prop === 'padding-block') {
    const block = prop.replace('-block', '')
    return sides([`${block}-top`, `${block}-bottom`], parts)
  }
  if (prop === 'margin-inline' || prop === 'padding-inline') {
    const inline = prop.replace('-inline', '')
    return sides([`${inline}-left`, `${inline}-right`], parts)
  }
  return [{ prop: alias[prop] ?? prop, value, important }]
}

const tokens = new Map<string, string>()
for (const match of tokensCss.matchAll(/(--[\w-]+)\s*:\s*([^;]+);/g)) {
  // `:root` is the first block; the dark theme redefines colours only, and the
  // measurements below are theme independent (sizes, not colours).
  if (!tokens.has(match[1])) tokens.set(match[1], match[2].trim())
}

/** Expands `var(--x)` (including a fallback) so the assertions can use pixels. */
function resolveVars(value: string): string {
  let out = value
  for (let guard = 0; guard < 8 && out.includes('var('); guard += 1) {
    out = out.replace(/var\(\s*(--[\w-]+)\s*(?:,\s*([^)]+))?\)/g, (_all, name: string, fallback?: string) => {
      const found = tokens.get(name)
      return found ?? fallback?.trim() ?? ''
    })
  }
  return out.trim()
}

function px(value: string | undefined): number {
  const resolved = resolveVars(value ?? '')
  if (resolved === '0') return 0
  const match = /^(-?[\d.]+)px$/.exec(resolved)
  if (match) return Number(match[1])
  // Only the forms this sheet uses: `calc(A + B)` / `calc(A - B)` of lengths.
  const calc = /^calc\(\s*(-?[\d.]+)px\s*([+-])\s*(-?[\d.]+)px\s*\)$/.exec(resolved)
  if (!calc) throw new Error(`not a pixel length: ${String(value)}`)
  return calc[2] === '+' ? Number(calc[1]) + Number(calc[3]) : Number(calc[1]) - Number(calc[3])
}

type Rule = {
  selector: string
  specificity: [number, number, number]
  order: number
  declarations: Declaration[]
}

function specificityOf(selector: string): [number, number, number] {
  const ids = (selector.match(/#[\w-]+/g) ?? []).length
  const classes = (selector.match(/\.[\w-]+/g) ?? []).length
  const pseudos = (selector.match(/:[\w-]+/g) ?? []).filter((name) => !name.startsWith('::')).length
  const pseudoElements = (selector.match(/::[\w-]+/g) ?? []).length
  const tags =
    (selector.match(/(^|[\s>+~])([a-z][\w-]*)/g) ?? []).length + pseudoElements
  return [ids, classes + pseudos, tags]
}

/** Top-level rules only: media queries are measured in a browser, not here. */
function parseRules(css: string): Rule[] {
  const body = css.replace(/\/\*[\s\S]*?\*\//g, '')
  const rules: Rule[] = []
  let order = 0
  let index = 0
  while (index < body.length) {
    const open = body.indexOf('{', index)
    if (open === -1) break
    const prelude = body.slice(index, open).trim()
    if (prelude.startsWith('@')) {
      let depth = 1
      let cursor = open + 1
      while (cursor < body.length && depth > 0) {
        if (body[cursor] === '{') depth += 1
        else if (body[cursor] === '}') depth -= 1
        cursor += 1
      }
      index = cursor
      continue
    }
    const close = body.indexOf('}', open)
    const block = body.slice(open + 1, close)
    for (const selector of prelude.split(',')) {
      const declarations: Declaration[] = []
      for (const chunk of block.split(';')) {
        const colon = chunk.indexOf(':')
        if (colon === -1) continue
        const prop = chunk.slice(0, colon).trim()
        if (!prop || prop.startsWith('--')) continue
        const raw = chunk.slice(colon + 1).trim()
        const important = /!\s*important$/.test(raw)
        const value = raw.replace(/!\s*important$/, '').trim()
        declarations.push(...expandShorthand(prop, value, important))
      }
      rules.push({
        selector: selector.trim(),
        specificity: specificityOf(selector.trim()),
        order: (order += 1),
        declarations,
      })
    }
    index = close + 1
  }
  return rules
}

const rules = parseRules(chatCss)

/** Splits a selector into compounds, keeping `>` / descendant combinators. */
function compoundsOf(selector: string): { compound: string; combinator: string }[] {
  const normalised = selector.replace(/\s*([>+~])\s*/g, ' $1 ').replace(/\s+/g, ' ')
  const tokens = normalised.split(' ')
  const out: { compound: string; combinator: string }[] = []
  let combinator = ' '
  for (const token of tokens) {
    if (token === '>' || token === '+' || token === '~') {
      combinator = token
      continue
    }
    out.push({ compound: token, combinator })
    combinator = ' '
  }
  return out
}

/** `null` means "cannot match a resting element", e.g. `:hover` or `:has`. */
function compoundMatches(compound: string, element: ElementPath): boolean | null {
  if (/\[|:has\(|:not\(|:hover|:focus|:active|:disabled|::/.test(compound)) return null
  const classes = [...compound.matchAll(/\.([\w-]+)/g)].map((match) => match[1])
  if (classes.some((name) => !element.classes.includes(name))) return false
  const tag = /^([a-z][\w-]*)/.exec(compound)?.[1]
  if (tag && tag !== element.tag) return false
  if (compound.includes(':first-child') && !element.first) return false
  if (compound.includes(':last-child') && !element.last) return false
  return true
}

function selectorMatches(selector: string, path: ElementPath[]): boolean {
  const compounds = compoundsOf(selector)
  if (compounds.length === 0) return false
  let cursor = path.length - 1
  const matches = compoundMatches(compounds[compounds.length - 1].compound, path[cursor])
  if (matches !== true) return false
  for (let index = compounds.length - 2; index >= 0; index -= 1) {
    const combinator = compounds[index + 1].combinator
    if (combinator === '+' || combinator === '~') return false
    let found = false
    if (combinator === '>') {
      cursor -= 1
      if (cursor >= 0) found = compoundMatches(compounds[index].compound, path[cursor]) === true
    } else {
      for (let back = cursor - 1; back >= 0; back -= 1) {
        if (compoundMatches(compounds[index].compound, path[back]) === true) {
          cursor = back
          found = true
          break
        }
      }
    }
    if (!found) return false
  }
  return true
}

/** The declarations that win for one element: specificity, then source order. */
function styleOf(path: ElementPath[]): Map<string, string> {
  const winners = new Map<string, { value: string; rank: [number, number, number, number, number] }>()
  for (const rule of rules) {
    if (!selectorMatches(rule.selector, path)) continue
    for (const declaration of rule.declarations) {
      const rank: [number, number, number, number, number] = [
        declaration.important ? 1 : 0,
        rule.specificity[0],
        rule.specificity[1],
        rule.specificity[2],
        rule.order,
      ]
      const previous = winners.get(declaration.prop)
      const better =
        !previous ||
        rank[0] > previous.rank[0] ||
        (rank[0] === previous.rank[0] &&
          (rank[1] > previous.rank[1] ||
            (rank[1] === previous.rank[1] &&
              (rank[2] > previous.rank[2] ||
                (rank[2] === previous.rank[2] &&
                  (rank[3] > previous.rank[3] ||
                    (rank[3] === previous.rank[3] && rank[4] > previous.rank[4])))))))
      if (better) winners.set(declaration.prop, { value: declaration.value, rank })
    }
  }
  return new Map([...winners].map(([prop, winner]) => [prop, winner.value]))
}

const thread: ElementPath = { tag: 'div', classes: ['chat-thread-inner'] }
const agentMessage: ElementPath[] = [
  thread,
  { tag: 'article', classes: ['chat-msg'] },
  { tag: 'div', classes: ['chat-body-with-copy', 'chat-body-agent'] },
]

/** The answer itself: the one element the live transcript renders prose into. */
const answerPath: ElementPath[] = [
  ...agentMessage,
  { tag: 'div', classes: ['chat-prose', 'chat-live-text', 'chat-markdown'], first: true, last: true },
]

describe('live answer typography', () => {
  it('sets a 13.5px answer on a 21px line in --fg, still wrapping as markdown', () => {
    const answer = styleOf(answerPath)
    expect(px(answer.get('font-size'))).toBe(13.5)
    expect(px(answer.get('line-height'))).toBe(21)
    expect(answer.get('color')).toBe('var(--fg)')
    // `pre-wrap` here painted the source newlines as blank lines on top of the
    // markdown structure; it must stay `normal` for the answer only.
    expect(answer.get('white-space')).toBe('normal')
    expect(answer.get('overflow-wrap')).toBe('anywhere')
  })

  it('keeps 12px between paragraphs and 4px between list items', () => {
    const paragraph = styleOf([...answerPath, { tag: 'p', classes: [] }])
    expect(px(paragraph.get('margin-top'))).toBe(0)
    expect(px(paragraph.get('margin-bottom'))).toBe(12)

    const list = styleOf([...answerPath, { tag: 'ul', classes: [] }])
    expect(px(list.get('margin-bottom'))).toBe(8)
    const item = styleOf([...answerPath, { tag: 'ul', classes: [] }, { tag: 'li', classes: [] }])
    expect(px(item.get('margin-bottom'))).toBe(4)
    // The line box inside an item is already spaced by the gap above.
    expect(Number(item.get('line-height'))).toBe(1.5)
  })

  it('scales headings to 17/15/13.5px with 16-20px above and 6-8px below', () => {
    const expected = [
      { tag: 'h1', size: 17 },
      { tag: 'h2', size: 15 },
      { tag: 'h3', size: 13.5 },
    ]
    for (const { tag, size } of expected) {
      const heading = styleOf([...answerPath, { tag, classes: [] }])
      expect(px(heading.get('font-size')), tag).toBe(size)
      expect(px(heading.get('margin-top')), tag).toBeGreaterThanOrEqual(16)
      expect(px(heading.get('margin-top')), tag).toBeLessThanOrEqual(20)
      expect(px(heading.get('margin-bottom')), tag).toBeGreaterThanOrEqual(6)
      expect(px(heading.get('margin-bottom')), tag).toBeLessThanOrEqual(8)
    }
  })

  it('drops the outer margins of the first and last block', () => {
    const firstHeading = styleOf([
      ...agentMessage,
      { tag: 'div', classes: ['chat-prose', 'chat-live-text', 'chat-markdown'] },
      { tag: 'h2', classes: [], first: true },
    ])
    expect(px(firstHeading.get('margin-top'))).toBe(0)

    const lastParagraph = styleOf([
      ...agentMessage,
      { tag: 'div', classes: ['chat-prose', 'chat-live-text', 'chat-markdown'] },
      { tag: 'p', classes: [], last: true },
    ])
    expect(px(lastParagraph.get('margin-bottom'))).toBe(0)
  })

  it('keeps fenced code preformatted inside its own scroller', () => {
    const codeBlock = styleOf([...answerPath, { tag: 'div', classes: ['chat-code-block'] }])
    expect(codeBlock.get('overflow')).toBe('hidden')

    const pre = styleOf([
      ...answerPath,
      { tag: 'div', classes: ['chat-code-block'] },
      { tag: 'pre', classes: [] },
    ])
    expect(pre.get('overflow-x')).toBe('auto')
    expect(pre.get('white-space')).toBeUndefined()

    const code = styleOf([
      ...answerPath,
      { tag: 'div', classes: ['chat-code-block'] },
      { tag: 'pre', classes: [] },
      { tag: 'code', classes: [] },
    ])
    expect(code.get('white-space')).toBe('pre')
    expect(code.get('font-family')).toBe('var(--font-mono)')
  })

  it('scrolls a wide table inside its wrapper instead of the message column', () => {
    const wrap = styleOf([...answerPath, { tag: 'div', classes: ['chat-table-wrap'] }])
    expect(wrap.get('overflow-x')).toBe('auto')
    expect(wrap.get('max-width')).toBe('100%')

    const column = styleOf([thread, { tag: 'div', classes: ['chat-thread'] }])
    expect(column.get('overflow-x')).toBe('hidden')
  })
})

describe('composer surfaces', () => {
  const composerPath: ElementPath[] = [{ tag: 'form', classes: ['chat-composer'] }]

  it('rests on --shadow-xs over a light border', () => {
    const rest = styleOf(composerPath)
    expect(rest.get('box-shadow')).toBe('var(--shadow-xs)')
    expect(rest.get('border')).toBe('1px solid var(--border)')
    expect(rest.get('max-width')).toBe('760px')
  })

  it('focuses with --shadow-sm and one brand-coloured ring', () => {
    // `:focus-within` cannot match a resting element, so read the rule that
    // declares it directly: it is the state the browser paints on focus.
    const rule = rules.find((entry) => entry.selector === '.chat-composer:focus-within')
    expect(rule, 'no :focus-within rule for .chat-composer').toBeDefined()
    const shadow = rule!.declarations.find((entry) => entry.prop === 'box-shadow')!.value
    expect(shadow).toContain('var(--shadow-sm)')
    // Exactly one ring, and it is the accent colour: no second glow underneath.
    expect((shadow.match(/0 0 0/g) ?? []).length).toBe(1)
    expect(shadow).toContain('var(--accent)')
  })

  it('shows a static accent edge while a turn runs, with no travelling gradient', () => {
    const working = rules.find((entry) => entry.selector === '.chat-composer.is-working')!
    expect(working, 'no .is-working rule').toBeDefined()
    const props = working.declarations.map((entry) => entry.prop)
    expect(props).not.toContain('animation')
    expect(props).not.toContain('animation-name')
    expect(props).not.toContain('background')
    expect(props).not.toContain('background-image')
    const border = working.declarations.find((entry) => entry.prop === 'border-color')!.value
    expect(border).not.toBe('transparent')
    expect(border).toContain('var(--accent)')
    // Nothing left to animate: the keyframes the gradient used are gone.
    expect(chatCss).not.toContain('chat-composer-glow')
  })
})

describe('composer field layers', () => {
  // The mirror and the sizer predict where the textarea wraps. If one of the
  // three drifts in face, size, leading or padding, the caret and the painted
  // skill blocks part ways.
  const path = (classes: string[], tag: string): ElementPath[] => [
    { tag: 'form', classes: ['chat-composer'] },
    { tag: 'div', classes: ['chat-composer-field'] },
    { tag, classes },
  ]
  const textarea = styleOf(path([], 'textarea'))
  const mirror = styleOf(path(['chat-composer-mirror'], 'div'))
  const sizer = styleOf(path(['chat-composer-sizer'], 'div'))

  it('keeps every layer on the same face, size, leading and wrapping', () => {
    for (const style of [mirror, sizer]) {
      expect(style.get('font-size')).toBe(textarea.get('font-size'))
      expect(style.get('line-height')).toBe(textarea.get('line-height'))
    }
    // The textarea keeps the platform's `pre-wrap` wrapping; the two painted
    // layers have to declare it explicitly and identically.
    for (const style of [mirror, sizer]) {
      expect(style.get('white-space')).toBe('pre-wrap')
      expect(style.get('overflow-wrap')).toBe('break-word')
      expect(style.get('word-break')).toBe('normal')
    }
    expect(mirror.get('font-size')).toBe(sizer.get('font-size'))
    expect(mirror.get('line-height')).toBe(sizer.get('line-height'))
  })

  it('keeps the resting mirror and sizer padding identical to the textarea', () => {
    for (const style of [mirror, sizer]) {
      expect(style.get('padding-top')).toBe(textarea.get('padding-top'))
      expect(style.get('padding-bottom')).toBe(textarea.get('padding-bottom'))
      expect(style.get('padding-left')).toBe(textarea.get('padding-left'))
      // No permanent scrollbar gutter in the resting field: the old +10px
      // reservation painted a rectangular strip beside the caret.
      expect(px(style.get('padding-right'))).toBe(px(textarea.get('padding-right')))
    }
    expect(textarea.get('scrollbar-gutter')).toBeUndefined()
  })

  it('never paints a native focus outline inside the composer field', () => {
    const focusedTextarea = rules.find(
      (entry) =>
        entry.selector === '.chat-composer textarea:focus-visible' ||
        entry.selector.includes('.chat-composer textarea:focus-visible'),
    )
    expect(focusedTextarea, 'no explicit textarea :focus-visible outline reset').toBeDefined()
    expect(focusedTextarea!.declarations.find((entry) => entry.prop === 'outline')?.value).toBe('none')
    // The fields only scroll vertically when overflowing; a horizontal
    // scrollbar track must not appear beside arrow-key caret movement.
    expect(textarea.get('overflow-x')).toBe('hidden')
  })
})

describe('welcome state', () => {
  it('still centres the composer in an empty conversation', () => {
    const blank = styleOf([{ tag: 'div', classes: ['chat-thread-col', 'is-blank'] }])
    expect(blank.get('justify-content')).toBe('center')
    // 5vh below the field keeps the pair optically centred, not box centred.
    expect(blank.get('padding-bottom')).toBe('5vh')
    const wrap = styleOf([
      { tag: 'div', classes: ['chat-thread-col', 'is-blank'] },
      { tag: 'div', classes: ['chat-composer-wrap'] },
    ])
    expect(px(wrap.get('padding-top'))).toBe(0)
  })
})
