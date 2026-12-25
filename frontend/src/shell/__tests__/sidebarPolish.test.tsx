import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { cleanup, render, screen } from '@testing-library/react'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, describe, expect, it } from 'vitest'
import { AppRoutes } from '../../App'
import type { TauriInternals } from '../../host/tauri'
import { SIDE_NAV_ROUTES, TOOL_ROUTES } from '../routes'

/**
 * LIVE-04: the sidebar reads as one column of rows.
 *
 * jsdom has no cascade and Vitest stubs `*.css` imports, so the stylesheet is
 * read as text; the rendered DOM is asserted separately. Each assertion below
 * fails on the previous markup/CSS, not on a copied snapshot.
 */
const shellCss = readFileSync(resolve(process.cwd(), 'src/shell/shell.css'), 'utf8')
const chatCss = readFileSync(resolve(process.cwd(), 'src/pages/chat/chat.css'), 'utf8')
const baseCss = readFileSync(resolve(process.cwd(), 'src/design/base.css'), 'utf8')

/** The declarations of the first rule whose selector list holds `selector`. */
function ruleFor(css: string, selector: string): string {
  const body = css.replace(/\/\*[\s\S]*?\*\//g, '')
  let from = 0
  for (;;) {
    const at = body.indexOf(selector, from)
    if (at === -1) return ''
    const after = body[at + selector.length]
    // `.wb-stat` must not match `.wb-stat-grid`, `.nav-item` not `.nav-item.is-active`.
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

function renderAt(path: string) {
  return render(
    <MemoryRouter initialEntries={[path]}>
      <AppRoutes />
    </MemoryRouter>,
  )
}

const LONG_TITLE = '审计 2026 年第三季度全部迁移产物与回退记录，含逐条复核结论'

/** A live ledger with one long row and one running row, as the host returns it. */
function installHost() {
  const row = (id: string, title: string, status: string) => ({
    id,
    runtimeId: 'pi',
    title,
    status,
    nativeId: `native-${id}`,
    model: 'auto/gpt-5',
    projectPath: 'D:\\project\\anvil-long-project-name',
    pinned: false,
    archived: false,
    messageCount: 4,
    parentId: '',
    branchAt: 0,
    createdAt: '2026-12-01T00:00:00Z',
    updatedAt: '2026-12-01T00:00:00Z',
    preview: '',
  })
  const internals = {
    invoke: async (command: string, args?: Record<string, unknown>) => {
      if (command === 'catalog_snapshot' || command === 'catalog_refresh') {
        return { agents: [], runtimes: [], models: [], catalogVersion: 2, scanning: false }
      }
      if (command === 'session_list') {
        const query = (args?.query ?? {}) as { includeArchived?: boolean }
        const rows = [row('s-long', LONG_TITLE, 'idle'), row('s-run', '运行中的会话', 'running')]
        return {
          sessions: query.includeArchived
            ? [...rows, { ...row('s-archived', '已归档的会话', 'idle'), archived: true }]
            : rows,
          total: rows.length,
        }
      }
      if (command === 'session_projects') {
        return [
          {
            path: 'D:\\project\\anvil-long-project-name',
            name: 'anvil-long-project-name',
            sessions: 2,
            updatedAt: '2026-12-01T00:00:00Z',
          },
        ]
      }
      if (command === 'workspace_defaults') {
        return { defaultWorkspace: 'C://Users//A//Anvil', projectsRoot: 'C://Users//A//Anvil//Projects' }
      }
      if (command === 'workspace_ensure') return 'C://Users//A//Anvil'
      if (command === 'pi_subagent_status') {
        return { installed: false, canInstall: false, extensionDir: '', detail: '' }
      }
      if (command === 'session_events') return []
      return null
    },
    listen: async () => () => undefined,
  }
  Object.defineProperty(window, '__TAURI_INTERNALS__', {
    configurable: true,
    value: internals as unknown as TauriInternals,
  })
}

afterEach(() => {
  cleanup()
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
  window.localStorage.clear()
})

describe('sidebar rows', () => {
  it('gives every navigation entry the same 16px leading icon column', () => {
    const { container } = renderAt('/')
    const leading = [
      ...container.querySelectorAll('.nav-item > svg:first-child'),
      ...container.querySelectorAll('.nav-flyout-icon > svg'),
    ]
    // Search, the four primary entries, the tools trigger, then the five tools.
    expect(leading).toHaveLength(1 + SIDE_NAV_ROUTES.length + 1 + TOOL_ROUTES.length)
    for (const icon of leading) {
      expect(icon.getAttribute('width')).toBe('16')
      expect(icon.getAttribute('height')).toBe('16')
    }

    const row = ruleFor(shellCss, '.nav-item')
    expect(row).toMatch(/padding-inline:\s*var\(--space-4\)/)
    expect(row).toMatch(/padding-block:\s*var\(--space-3\)/)
    // The fixed column, not the artwork's intrinsic width, is what lines the
    // labels up: this rule is what keeps a 12px or 18px glyph from moving text.
    expect(ruleFor(shellCss, '.nav-item > svg:first-child')).toMatch(/width:\s*16px/)
  })

  it('keeps meetings in the primary list, puts Super Bot in the Bot slot and moves channels into the tools menu', () => {
    const { container } = renderAt('/')
    const ids = Array.from(container.querySelectorAll('[data-nav-entry][data-group="primary"]')).map(
      (entry) => entry.id,
    )
    expect(ids).toEqual(['nav-workbench', 'nav-chat', 'nav-meetings', 'nav-superbot'])

    const channels = container.querySelector('#tools-menu #nav-channels')
    expect(channels).not.toBeNull()
    expect(channels).toHaveAttribute('data-group', 'tools')
    expect(channels).toHaveAttribute('href', '/channels')

    // The original Bot settings page is still reachable at /agents from tools.
    const agents = container.querySelector('#tools-menu #nav-agents')
    expect(agents).not.toBeNull()
    expect(agents).toHaveAttribute('data-group', 'tools')
    expect(agents).toHaveAttribute('href', '/agents')
  })

  it('marks the current row with a quiet plate and leaves focus its own outline', () => {
    const { container } = renderAt('/chat')
    expect(container.querySelector('#nav-chat')).toHaveClass('is-active')
    expect(container.querySelector('#nav-workbench')).not.toHaveClass('is-active')

    const active = ruleFor(shellCss, '.nav-item.is-active')
    expect(active).toMatch(/background:\s*var\(--accent-soft\)/)
    expect(active).toMatch(/font-weight:\s*600/)
    // Selection is a colour/weight change; the shadow was the thing that made
    // the row look raised. Focus is still the global outline, a separate signal.
    expect(active).not.toMatch(/box-shadow/)
    expect(ruleFor(baseCss, ':focus-visible')).toMatch(/outline:\s*2px solid var\(--accent\)/)
  })

  it('keeps the tools menu entries and their icons untouched', () => {
    const { container } = renderAt('/')
    const items = Array.from(container.querySelectorAll('#tools-menu [role="menuitem"]'))
    expect(items).toHaveLength(TOOL_ROUTES.length)
    for (const [index, item] of items.entries()) {
      expect(item.getAttribute('href')).toBe(TOOL_ROUTES[index].path)
      expect(item.querySelector('.nav-flyout-icon > svg')).not.toBeNull()
    }
    // The trigger's chevron is a disclosure mark, not an entry icon; only the
    // entry glyphs were normalised.
    const trigger = screen.getByRole('button', { name: '工具与自动化' })
    expect(trigger.querySelector('svg:last-child')?.getAttribute('width')).toBe('12')
  })
})

describe('history column', () => {
  it('offers the new chat, search and archive controls in place, outside the scroller', async () => {
    installHost()
    renderAt('/chat')
    const history = screen.getByTestId('chat-history')
    await screen.findByTestId('chat-history-live-list')

    const controls = [
      screen.getByTestId('chat-history-new'),
      screen.getByTestId('chat-history-search'),
      screen.getByTestId('chat-history-archived-toggle'),
    ]
    const stack = Array.from(
      history.querySelectorAll(
        '.chat-history-new-btn, .chat-history-search, .chat-history-archived-toggle',
      ),
    )
    expect(stack).toHaveLength(3)
    expect(stack[0]).toBe(controls[0])
    // The search test id sits on the input inside its label.
    expect(stack[1].contains(controls[1])).toBe(true)
    expect(stack[2]).toBe(controls[2])

    const scroller = history.querySelector('.chat-history-scroll')
    expect(scroller).not.toBeNull()
    for (const control of stack) expect(scroller?.contains(control)).toBe(false)
    expect(scroller?.contains(screen.getByTestId('chat-history-live-list'))).toBe(true)
  })

  it('stacks one frame, not three, and scrolls only the list', () => {
    // The panel's own top border, the new-chat box and the archived toggle were
    // three frames between the tools and the conversations. The heading now
    // separates the section and the search keeps the only field.
    expect(ruleFor(chatCss, '.chat-history')).not.toMatch(/border-top/)
    expect(ruleFor(chatCss, '.chat-history-new-btn')).toMatch(/border:\s*1px solid transparent/)
    expect(ruleFor(chatCss, '.chat-history-search')).toMatch(/border:\s*1px solid transparent/)
    expect(ruleFor(chatCss, '.chat-history-archived-toggle')).toMatch(/border:\s*1px solid transparent/)
    expect(ruleFor(chatCss, '.chat-history-new-btn')).not.toMatch(/dashed/)

    // One scroller inside the sidebar: the panel gives up its height, the list
    // takes the remainder and scrolls on its own.
    expect(ruleFor(chatCss, '.chat-history')).toMatch(/flex:\s*1 1 auto/)
    expect(ruleFor(chatCss, '.chat-history')).toMatch(/min-height:\s*0/)
    const scroll = ruleFor(chatCss, '.chat-history-scroll')
    expect(scroll).toMatch(/overflow-y:\s*auto/)
    expect(scroll).toMatch(/min-height:\s*0/)
    expect(scroll).toMatch(/flex:\s*1 1 auto/)
    // The head and the three controls keep their height; only the list gives,
    // otherwise a long history squeezes the search field instead of scrolling.
    for (const selector of [
      '.chat-history-head',
      '.chat-history-new-btn',
      '.chat-history-search',
      '.chat-history-archived-toggle',
    ]) {
      expect(ruleFor(chatCss, selector), selector).toMatch(/flex:\s*none/)
    }
  })

  it('truncates a long name in the row but keeps the whole name on hover', async () => {
    installHost()
    renderAt('/chat')
    const label = await screen.findByText(LONG_TITLE)
    const row = label.closest('button')
    expect(row).not.toBeNull()
    // The native tooltip is the full ledger title, not the generic "open".
    expect(row).toHaveAttribute('title', LONG_TITLE)
    // The accessible name still carries it for keyboard and assistive input.
    expect(row?.textContent).toContain(LONG_TITLE)

    const title = ruleFor(chatCss, '.chat-history-title')
    expect(title).toMatch(/overflow:\s*hidden/)
    expect(title).toMatch(/text-overflow:\s*ellipsis/)
    expect(title).toMatch(/white-space:\s*nowrap/)
  })

  it('reserves the more-button column before it is hovered', async () => {
    installHost()
    renderAt('/chat')
    const list = await screen.findByTestId('chat-history-live-list')
    const rows = Array.from(list.querySelectorAll('.chat-history-row'))
    expect(rows).toHaveLength(2)
    for (const row of rows) {
      expect(row.querySelector('.chat-history-actions-trigger')).not.toBeNull()
    }
    expect(ruleFor(chatCss, '.chat-history-actions-trigger')).toMatch(/flex:\s*0 0 22px/)
  })
})

describe('app surface', () => {
  it('keeps chrome unselectable and opts only content back in', () => {
    // This is a client window, not a web page: dragging across menu labels or
    // history rows must not paint a selection.
    const surface = ruleFor(baseCss, 'html,\nbody')
    expect(surface).toMatch(/-webkit-user-select:\s*none/)
    expect(surface).toMatch(/user-select:\s*none/)
    // Fields and code stay copyable everywhere.
    for (const selector of ['input,\ntextarea', 'pre,\ncode']) {
      expect(ruleFor(baseCss, selector), selector).toMatch(/user-select:\s*text/)
    }
    // The conversation is content; its text can still be selected and copied.
    expect(ruleFor(chatCss, '.chat-thread-inner')).toMatch(/user-select:\s*text/)
    expect(ruleFor(chatCss, '.chat-markdown')).toMatch(/user-select:\s*text/)
  })

  it('reveals the project + only when its header is hovered or focused', () => {
    expect(ruleFor(chatCss, '.chat-history-project-new')).toMatch(/opacity:\s*0/)
    expect(
      ruleFor(chatCss, '.chat-history-live-project:hover .chat-history-project-new'),
    ).toMatch(/opacity:\s*1/)
    expect(ruleFor(chatCss, '.chat-history-project-new:focus-visible')).toMatch(/opacity:\s*1/)
  })
})

describe('parked footer', () => {
  it('keeps the runtime and account cards in the DOM and hides them by clip', () => {
    renderAt('/')
    const foot = document.querySelector('.sidebar-foot')
    expect(foot).toHaveClass('is-collapsed')
    expect(foot?.querySelector('.runtime-mini')).not.toBeNull()
    expect(foot?.querySelector('.user-chip')).not.toBeNull()

    const hidden = ruleFor(shellCss, '.sidebar-foot.is-collapsed .user-chip')
    expect(hidden).toMatch(/position:\s*absolute/)
    expect(hidden).toMatch(/width:\s*1px/)
    expect(hidden).toMatch(/height:\s*1px/)
    expect(hidden).toMatch(/padding:\s*0/)
    expect(hidden).toMatch(/overflow:\s*hidden/)
    expect(hidden).toMatch(/clip-path:\s*inset\(50%\)/)

    // The update entry lives in the same footer and is not parked: the hiding
    // selector may only name the two cards.
    const groupStart = shellCss.indexOf('.sidebar-foot.is-collapsed .runtime-mini')
    const group = shellCss.slice(groupStart, shellCss.indexOf('{', groupStart))
    expect(group).toContain('.runtime-mini')
    expect(group).toContain('.user-chip')
    expect(group).not.toContain('sidebar-update')
  })
})
