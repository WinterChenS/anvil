import { cleanup, render, screen, within } from '@testing-library/react'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, describe, expect, it } from 'vitest'
import { AppRoutes } from '../../App'
import { PRODUCT_ROUTES, SHELL_ROUTES, SIDE_NAV_ROUTES, TOOL_ROUTES } from '../routes'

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
    // The prototype's nine are still all reachable; the Bot page moved to the
    // tools menu while Super Bot took the primary slot at the same position.
    const prototypePaths = SHELL_ROUTES.map((route) => route.path)
    const prototype = entries.filter((entry) =>
      prototypePaths.includes(entry.getAttribute('data-route-path') ?? ''),
    )
    expect(new Set(prototype.map((entry) => entry.getAttribute('data-route-path')))).toEqual(
      new Set(prototypePaths),
    )
    expect(entries.find((entry) => entry.id === 'nav-agents')?.getAttribute('data-group')).toBe('tools')
    expect(entries.find((entry) => entry.id === 'nav-superbot')?.getAttribute('data-group')).toBe('primary')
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

  it('marks the channels product route active without touching the frozen nine', () => {
    const { container } = renderAt('/channels')
    expect(screen.getByTestId('channels-page')).toHaveAttribute('data-sample', 'false')
    expect(screen.getByTestId('page-marker')).toHaveTextContent('DINGTALK-IM channels · /channels')
    const current = container.querySelectorAll('[aria-current="page"]')
    expect(current).toHaveLength(1)
    expect(current[0].getAttribute('data-route-path')).toBe('/channels')
    expect(SHELL_ROUTES.some((route) => route.path === '/channels')).toBe(false)
    expect(PRODUCT_ROUTES.some((route) => route.id === 'channels')).toBe(true)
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
    expect(screen.queryByRole('link', { name: 'Anvil' })).toBeNull()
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

  it('marks the main column with the active route so a page can own the window top', () => {
    // macOS and Linux reserve the title-bar strip on `.main`; the conversation
    // paints its own header up to the window edge, so the column has to say
    // which page it is holding.
    const workbench = renderAt('/')
    expect(workbench.container.querySelector('.main')).toHaveAttribute('data-route', 'workbench')
    cleanup()
    const chat = renderAt('/chat')
    expect(chat.container.querySelector('.main')).toHaveAttribute('data-route', 'chat')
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
    expect(screen.queryByRole('link', { name: 'Anvil' })).toBeNull()
  })

  it('starts the sidebar with the search row instead of a brand block', () => {
    const { container } = renderAt('/')
    const sidebar = container.querySelector('.sidebar')
    expect(sidebar?.firstElementChild).toBe(screen.getByRole('button', { name: '搜索' }))
    expect(container.querySelector('.brand')).toBeNull()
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
    // Primary is the product navigation order (Super Bot replaces the Bot
    // slot); the tools list holds the old Bot settings plus product tools.
    expect(primary.map((entry) => entry.getAttribute('data-group'))).toEqual(
      SIDE_NAV_ROUTES.map((route) => route.group),
    )
    expect(primary.map((entry) => entry.getAttribute('data-route-path'))).toEqual(
      SIDE_NAV_ROUTES.map((route) => route.path),
    )
    expect(tools.map((entry) => entry.getAttribute('data-route-path'))).toEqual(
      TOOL_ROUTES.map((route) => route.path),
    )
    // Every prototype screen and product screen remains reachable exactly once.
    const reachable = new Set(
      [...primary, ...tools].map((entry) => entry.getAttribute('data-route-path')),
    )
    expect(reachable).toEqual(
      new Set([...SHELL_ROUTES.map((route) => route.path), ...PRODUCT_ROUTES.map((route) => route.path)]),
    )
    expect([...primary, ...tools]).toHaveLength(reachable.size)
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
