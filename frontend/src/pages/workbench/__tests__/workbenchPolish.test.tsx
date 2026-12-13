import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { cleanup, fireEvent, render, screen, within } from '@testing-library/react'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, describe, expect, it } from 'vitest'
import { AppRoutes } from '../../../App'
import { WORKBENCH_ROUTE } from '../../../shell/routes'

/**
 * LIVE-04: the workbench keeps every existing block and stops printing the
 * internal route marker. jsdom has no cascade, so the stylesheet is read as
 * text next to the rendered DOM; every assertion fails on the previous code.
 */
const workbenchCss = readFileSync(resolve(process.cwd(), 'src/pages/workbench/workbench.css'), 'utf8')

/** The declarations of the first rule whose selector list holds `selector`. */
function ruleFor(css: string, selector: string): string {
  const body = css.replace(/\/\*[\s\S]*?\*\//g, '')
  let from = 0
  for (;;) {
    const at = body.indexOf(selector, from)
    if (at === -1) return ''
    const after = body[at + selector.length]
    // `.wb-stat` must not match `.wb-stat-grid`.
    if (after !== undefined && !/[\s,{]/.test(after)) {
      from = at + selector.length
      continue
    }
    const open = body.indexOf('{', at)
    const close = body.indexOf('}', at)
    if (open !== -1 && (close === -1 || open < close)) {
      return body.slice(open + 1, body.indexOf('}', open))
    }
    from = at + selector.length
  }
}

function renderAt(url: string) {
  return render(
    <MemoryRouter initialEntries={[url]}>
      <AppRoutes />
    </MemoryRouter>,
  )
}

afterEach(cleanup)

describe('the workbench keeps its blocks and its order', () => {
  it('renders stats, the activity heatmap and the two-column split in that order', () => {
    const page = renderAt('/').container.querySelector('[data-testid="workbench-page"]') as HTMLElement
    const children = Array.from(page.children)
    const index = (selector: string) => children.findIndex((element) => element.matches(selector))

    expect(index('.wb-stats')).toBeGreaterThanOrEqual(0)
    expect(index('.wb-stats')).toBeLessThan(index('.wb-activity'))
    expect(index('.wb-activity')).toBeLessThan(index('.wb-split'))

    expect(page.querySelectorAll('.wb-stat')).toHaveLength(4)
    const split = page.querySelector('.wb-split') as HTMLElement
    expect(split.children).toHaveLength(2)
    // The heatmap plus the five cards of the split: nothing was folded away.
    expect(page.querySelectorAll('.wb-card')).toHaveLength(6)
  })

  it('keeps the heatmap range, legend, dates and the keyboard path when it has data', () => {
    const page = renderAt('/?sample=workbench').container.querySelector('[data-testid="workbench-page"]') as HTMLElement
    const activity = page.querySelector('.wb-activity') as HTMLElement
    expect(within(activity).getByRole('combobox', { name: 'Bot 工作活跃度' })).toBeInTheDocument()
    expect(activity.querySelectorAll('.wb-activity-legend i')).toHaveLength(5)
    expect(activity.querySelectorAll('[data-date]').length).toBeGreaterThan(0)

    // Focusing a cell is the keyboard path to the same tooltip as hovering.
    const cell = activity.querySelector('[data-date]:not(.is-future)') as HTMLElement
    fireEvent.focusIn(cell)
    expect(screen.getByRole('tooltip')).toBeInTheDocument()
    fireEvent.focusOut(cell)
    expect(screen.queryByRole('tooltip')).toBeNull()
  })
})

describe('the workbench head and cards', () => {
  it('puts the title and the existing actions on one baseline, and keeps both actions', () => {
    renderAt('/')
    const buttons = within(screen.getByTestId('workbench-page')).getAllByRole('button', {
      name: /配置 Bot|新建对话/,
    })
    expect(buttons).toHaveLength(2)

    expect(ruleFor(workbenchCss, '.wb-page-head')).toMatch(/align-items:\s*baseline/)
    expect(ruleFor(workbenchCss, '.wb-page-actions')).not.toMatch(/padding-top/)
    // Stacked on a narrow window, where a baseline would shift the actions sideways.
    const compact = workbenchCss.slice(workbenchCss.indexOf('@media (max-width: 620px)'))
    expect(compact).toMatch(/\.wb-page-head\s*\{[^}]*align-items:\s*flex-start/)
  })

  it('keeps one card boundary, lighter inner rules and tabular figures', () => {
    expect(ruleFor(workbenchCss, '.wb-stats')).toMatch(/border:\s*1px solid var\(--border\)/)
    expect(ruleFor(workbenchCss, '.wb-card')).toMatch(/border:\s*1px solid var\(--border\)/)
    expect(ruleFor(workbenchCss, '.wb-stat')).toMatch(/border-right:\s*1px solid var\(--wb-hairline\)/)
    expect(ruleFor(workbenchCss, '.wb-row')).toMatch(/border-bottom:\s*1px solid var\(--wb-hairline\)/)

    expect(ruleFor(workbenchCss, '.wb-stat-value')).toMatch(/font-variant-numeric:\s*tabular-nums/)
    expect(ruleFor(workbenchCss, '.wb-activity-metrics b')).toMatch(
      /font-variant-numeric:\s*tabular-nums/,
    )
  })

  it('explains the activity source once, not above and below the number', () => {
    const page = renderAt('/?sample=workbench').container.querySelector(
      '[data-testid="workbench-page"]',
    ) as HTMLElement
    const activity = page.querySelector('.wb-activity') as HTMLElement
    expect(within(activity).getAllByText('统计保存在本机，仅计算已完成的工作')).toHaveLength(1)
    // The legend stays with the chart after the duplicate line goes.
    expect(activity.querySelector('.wb-activity-foot .wb-activity-legend')).not.toBeNull()
  })

  it('tightens a real empty card while keeping a measured 0 apart from no data', () => {
    renderAt('/')
    const sessions = document.querySelector('[data-stat="sessions"]') as HTMLElement
    expect(sessions).toHaveAttribute('data-source', 'empty')
    expect(sessions.textContent).toContain('0')
    // The zero says what it is: nothing is connected, so it is not a measurement.
    expect(sessions.textContent).toContain('尚未接入运行时')

    expect(ruleFor(workbenchCss, "[data-workbench-mode='live'] .wb-empty")).toMatch(
      /padding-block:\s*var\(--space-4\)/,
    )
    // The no-source view keeps the roomier placeholder box.
    expect(ruleFor(workbenchCss, '.wb-empty')).toMatch(/padding:\s*var\(--space-9\) var\(--space-4\)/)
  })
})

describe('the internal route marker', () => {
  it('stays in the DOM and out of sight, exactly like the other nine screens', () => {
    renderAt('/')
    const marker = screen.getByTestId('page-marker')
    expect(marker).toHaveAttribute('id', 'route-marker')
    expect(marker).toHaveClass('sr-only')
    expect(marker).toHaveTextContent(WORKBENCH_ROUTE.marker)

    // Clipped, not removed: `display: none` would drop it from the
    // accessibility tree as well as the page.
    const hidden = ruleFor(workbenchCss, '.sr-only')
    expect(hidden).toMatch(/position:\s*absolute/)
    expect(hidden).toMatch(/width:\s*1px/)
    expect(hidden).toMatch(/height:\s*1px/)
    expect(hidden).toMatch(/clip:\s*rect\(0, 0, 0, 0\)/)
    expect(hidden).not.toMatch(/display:\s*none/)

    // The visible marker style is gone with it.
    expect(ruleFor(workbenchCss, '.wb-tech-marker')).toBe('')
  })
})
