import { cleanup, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { readFileSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, describe, expect, it } from 'vitest'
import { AppRoutes } from '../../App'
import type { TauriInternals } from '../../host/tauri'
import { PRIMARY_ROUTES, PRODUCT_ROUTES, ROUTE_ICONS, SHELL_ROUTES, SIDE_NAV_ROUTES, TOOL_ROUTES } from '../routes'

const shellCss = readFileSync(join(resolve(process.cwd(), 'src', 'shell'), 'shell.css'), 'utf8')

function renderAt(path: string) {
  return render(
    <MemoryRouter initialEntries={[path]}>
      <AppRoutes />
    </MemoryRouter>,
  )
}

afterEach(cleanup)

describe('shared shell', () => {
  it('renders every navigation entry, prototype screens in their own order', () => {
    const { container } = renderAt('/')
    const entries = Array.from(container.querySelectorAll<HTMLElement>('[data-nav-entry]'))
    // Primary links first, then the tools menu: the order the shell draws.
    const expected = [...SIDE_NAV_ROUTES, ...TOOL_ROUTES]
    expect(entries).toHaveLength(expected.length)
    // The prototype's nine are still all there, in the prototype's order: the
    // product screens are an addition, never a replacement.
    const prototype = entries.filter((entry) =>
      SHELL_ROUTES.some((route) => route.path === entry.getAttribute('href')),
    )
    expect(prototype.map((entry) => entry.getAttribute('aria-label'))).toEqual(
      SHELL_ROUTES.map((route) => route.navLabel),
    )
    expect(entries.map((entry) => entry.getAttribute('aria-label'))).toEqual(
      expected.map((route) => route.navLabel),
    )
    for (const [index, entry] of entries.entries()) {
      expect(entry.tagName).toBe('A')
      expect(entry.getAttribute('href')).toBe(expected[index].path)
      expect(entry.getAttribute('data-route-path')).toBe(expected[index].path)
    }
  })

  it('keeps aria-current on exactly the active route for all nine paths', () => {
    for (const route of SHELL_ROUTES) {
      cleanup()
      const { container } = renderAt(route.path)
      const current = container.querySelectorAll('[aria-current="page"]')
      expect(current, `aria-current for ${route.path}`).toHaveLength(1)
      expect(current[0].getAttribute('data-route-path')).toBe(route.path)
    }
  })

  it('renders the placeholder heading and marker for each route', () => {
    for (const route of SHELL_ROUTES) {
      cleanup()
      renderAt(route.path)
      expect(screen.getByRole('heading', { level: 1 })).toBeInTheDocument()
      if (route.id === 'workbench') {
        expect(screen.getByTestId('workbench-page')).toBeInTheDocument()
      } else if (route.id === 'chat') {
        expect(screen.getByTestId('chat-page')).toBeInTheDocument()
      } else if (route.id === 'agents') {
        expect(screen.getByTestId('agents-page')).toBeInTheDocument()
        expect(screen.getByTestId('page-marker')).toHaveTextContent(route.marker)
      } else if (route.id === 'skills') {
        expect(screen.getByTestId('skills-page')).toBeInTheDocument()
        expect(screen.getByTestId('page-marker')).toHaveTextContent(route.marker)
      } else if (route.id === 'mcp') {
        expect(screen.getByTestId('mcp-page')).toBeInTheDocument()
        expect(screen.getByTestId('page-marker')).toHaveTextContent(route.marker)
      } else {
        expect(screen.getByTestId('page-marker')).toHaveTextContent(route.marker)
      }
    }
  })

  it('gives icon-only controls accessible names and no extra back button', () => {
    renderAt('/')
    expect(screen.getByRole('link', { name: 'Anvil' })).toBeInTheDocument()
    expect(screen.getByRole('button', { name: '搜索' })).toBeInTheDocument()
    // The topbar's placeholder help button went with the topbar itself.
    expect(screen.queryByRole('button', { name: '帮助' })).toBeNull()
    expect(screen.getByRole('button', { name: '工具与自动化' })).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: '返回上一页' })).toBeNull()
    expect(screen.getByRole('main', { name: '主内容' })).toBeInTheDocument()
    // The build marker and the wordmark's subtitle were chrome, not content.
    expect(screen.queryByTestId('build-marker')).toBeNull()
    expect(screen.queryByText('本地智能体客户端 · v0.9')).toBeNull()
  })

  it('gives the page the full height: no topbar on any route', () => {
    for (const route of SHELL_ROUTES) {
      cleanup()
      const { container } = renderAt(route.path)
      expect(container.querySelector('.topbar'), `topbar for ${route.path}`).toBeNull()
      expect(container.querySelector('#topbar-crumb')).toBeNull()
      // Every page names itself; that h1 is what the removed strip duplicated.
      expect(screen.getByRole('heading', { level: 1 })).toBeInTheDocument()
      expect(screen.queryByRole('button', { name: '返回上一页' })).toBeNull()
    }
  })

  it('keeps search reachable from the sidebar on every route', () => {
    for (const route of SHELL_ROUTES) {
      cleanup()
      renderAt(route.path)
      expect(
        screen.getByRole('button', { name: '搜索' }),
        `search for ${route.path}`,
      ).toBeInTheDocument()
      expect(screen.queryByRole('button', { name: '帮助' })).toBeNull()
    }
  })

  it('does not render prototype fixture identity or counts in the normal entry', () => {
    renderAt('/')
    for (const fake of ['陈羽', '28 个输出物', '9 个已安装', '3 个服务', '5 个连接', '6 个任务', '本机运行中']) {
      expect(screen.queryByText(fake), `fixture text ${fake}`).toBeNull()
    }
    expect(screen.getByText('本地运行时')).toBeInTheDocument()
    expect(screen.getByText('未检测')).toBeInTheDocument()
    expect(screen.getByText('本地工作区')).toBeInTheDocument()
    expect(screen.getByText('未连接账号')).toBeInTheDocument()
    expect(screen.getByRole('link', { name: 'Anvil' })).toBeInTheDocument()
  })

  it('keeps the tools menu closed and out of the tab order by default', () => {
    renderAt('/')
    const trigger = screen.getByRole('button', { name: '工具与自动化' })
    expect(trigger).toHaveAttribute('aria-expanded', 'false')
    const menu = document.getElementById('tools-menu')
    expect(menu).not.toBeNull()
    const items = within(menu as HTMLElement).getAllByRole('menuitem', { hidden: true })
    expect(items).toHaveLength(TOOL_ROUTES.length)
    for (const item of items) {
      expect(item).toHaveAttribute('tabindex', '-1')
      expect(item).toHaveAttribute('aria-label')
    }
  })

  it('shows every entry through primary links and the tools menu', () => {
    const { container } = renderAt('/')
    const primary = Array.from(container.querySelectorAll('[data-nav-entry][data-group="primary"]'))
    const tools = Array.from(container.querySelectorAll('[data-nav-entry][data-group="tools"]'))
    // Product screens are primary: the prototype's three, plus one per product
    // route, and the tool list is untouched.
    expect(primary).toHaveLength(PRIMARY_ROUTES.length + PRODUCT_ROUTES.length)
    expect(tools).toHaveLength(TOOL_ROUTES.length)
    expect([...primary, ...tools]).toHaveLength(SHELL_ROUTES.length + PRODUCT_ROUTES.length)
  })

  it('falls back to the workbench with a diagnosable status for unknown paths', () => {
    renderAt('/unknown/route')
    expect(screen.getByTestId('page-placeholder')).toHaveAttribute('data-route', '/')
    expect(screen.getByTestId('page-marker')).toHaveTextContent('R0-04 workbench · /')
    const status = screen.getByRole('status')
    expect(status).toHaveTextContent('未找到路由 /unknown/route')
    expect(status).toHaveAttribute('data-route-status', 'fallback')
  })
})

describe('sidebar first screen (W1)', () => {
  it('keeps a 27px brand mark and the two fixed rows above the navigation', () => {
    const { container } = renderAt('/')
    const sidebar = container.querySelector('.sidebar') as HTMLElement
    const brand = sidebar.querySelector('.brand') as HTMLElement
    const mark = sidebar.querySelector('.brand-mark-img') as HTMLElement
    expect(mark).toHaveAttribute('src', '/brand-mark.png')
    // The 132×42 wordmark is gone: the mark plus the name is one nav row.
    expect(sidebar.querySelector('.brand-logo')).toBeNull()
    expect(brand).toHaveTextContent('Anvil')
    expect(shellCss).toMatch(/\.brand-mark-img\s*\{[^}]*width:\s*27px/s)
    expect(shellCss).toMatch(/\.brand-mark-img\s*\{[^}]*height:\s*27px/s)

    // Brand, global search, new chat: fixed above the scrolling history.
    const order = Array.from(
      sidebar.querySelectorAll<HTMLElement>('.brand, .sidebar-search, .sidebar-new-chat, .nav-group, .chat-history'),
    ).map((node) => ['brand', 'sidebar-search', 'sidebar-new-chat', 'nav-group', 'chat-history'].find((name) => node.classList.contains(name)))
    expect(order).toEqual(['brand', 'sidebar-search', 'sidebar-new-chat', 'nav-group', 'chat-history'])
    // One new-chat action in the sidebar: the panel keeps its own for the drawer.
    expect(shellCss).toContain('.sidebar .chat-history-new-btn {')
    expect(shellCss).toMatch(/\.sidebar \.chat-history-new-btn\s*\{[^}]*display:\s*none/s)
  })

  it('starts a new conversation from the top row', async () => {
    const internals = {
      invoke: async (command: string) => {
        if (command === 'session_list') return { sessions: [], total: 0, nextCursor: null }
        if (command === 'session_projects') return []
        return null
      },
    }
    ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ =
      internals as unknown as TauriInternals
    window.localStorage.setItem('anvil.chat.session', 'old-session')
    const user = userEvent.setup()
    renderAt('/agents')
    const button = screen.getByTestId('sidebar-new-chat')
    expect(button).toBeEnabled()
    await user.click(button)
    await waitFor(() => expect(screen.getByTestId('chat-page')).toBeInTheDocument())
    expect(window.localStorage.getItem('anvil.chat.session')).toBeNull()
    delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
  })

  it('enables the top row only when a conversation can actually be created', () => {
    renderAt('/')
    const button = screen.getByTestId('sidebar-new-chat')
    expect(button).toBeDisabled()
    expect(button).toHaveAttribute('title', '未接入（G1/G2）')
  })

  it('keeps workspace and runtime in the footer, and out of the page body', async () => {
    const user = userEvent.setup()
    const { container } = renderAt('/')
    const foot = container.querySelector('.sidebar-foot') as HTMLElement
    expect(foot.className).not.toContain('is-collapsed')
    expect(within(foot).getByText('本地运行时')).toBeInTheDocument()
    expect(within(foot).getByText('未检测')).toBeInTheDocument()
    expect(within(foot).getByText('本地工作区')).toBeInTheDocument()
    expect(within(foot).getByText('未连接账号')).toBeInTheDocument()
    // The workbench reports the consequence (a failed check), not the same line
    // — and that holds inside its expanded activity panel as well.
    await user.click(screen.getByTestId('workbench-activity-toggle'))
    const page = screen.getByTestId('workbench-page')
    expect(within(page).queryByText('本地运行时')).toBeNull()
    expect(within(page).queryByText('未检测到已就绪的运行时')).toBeNull()
  })

  it('gives each tool section its own glyph, and the active one to the trigger', () => {
    const { container } = renderAt('/')
    const glyphs = Array.from(container.querySelectorAll('#tools-menu [data-icon]')).map((node) =>
      node.getAttribute('data-icon'),
    )
    expect(glyphs).toEqual(TOOL_ROUTES.map((route) => ROUTE_ICONS[route.id]))
    expect(new Set(glyphs).size).toBe(TOOL_ROUTES.length)
    expect(container.querySelector('#nav-tools-trigger [data-icon]')).toHaveAttribute('data-icon', 'layers')
    cleanup()

    const mcp = renderAt('/mcp')
    expect(mcp.container.querySelector('#nav-tools-trigger [data-icon]')).toHaveAttribute('data-icon', 'plug')
  })
})
