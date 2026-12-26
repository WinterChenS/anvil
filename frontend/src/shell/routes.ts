import data from './routes.json'
import type { MessageKey } from '../i18n/catalogue'

export type ShellRouteGroup = 'primary' | 'tools'

export interface ShellRoute {
  id: string
  path: string
  source: string
  role: string
  title: string
  navLabel: string
  navKey: MessageKey
  titleKey: MessageKey
  breadcrumbKey: MessageKey
  group: ShellRouteGroup
  breadcrumbParent: string
  topbarActions: string[]
  topbarStatusKey?: MessageKey | null
  chrome: 'shell' | 'chat'
  navMeta?: string
  futureTask: string
  marker: string
}

export interface Viewport {
  name: string
  width: number
  height: number
  category: string
  mustAvoidHorizontalScroll: boolean
}

// Frozen to the prototype commit recorded in DESIGN-MANIFEST.json. The
// manifest itself lives under docs/ui/Agent-客户端产品原型 and is the source of
// truth for screens and responsive viewports.
export const PROTOTYPE_COMMIT = data.prototypeCommit

export const SHELL_ROUTES: readonly ShellRoute[] = data.screens as ShellRoute[]

export const PRIMARY_ROUTES = SHELL_ROUTES.filter((route) => route.group === 'primary')

/**
 * The glyph each section wears in the sidebar.
 *
 * Route ids are file/URL names (`workbench`, `mcp`), not icon names, so asking
 * `Icon` for one by id fell through to its default and gave five sections the
 * same grid. This map is the one place that decides the picture, and a new
 * route that forgets to appear here still gets a distinct-enough fallback.
 */
export const ROUTE_ICONS: Record<string, string> = {
  workbench: 'grid',
  chat: 'message',
  agents: 'bot',
  library: 'folder',
  skills: 'puzzle',
  mcp: 'plug',
  connectors: 'link',
  schedules: 'clock',
  settings: 'settings',
  meetings: 'mic',
  channels: 'link',
  superbot: 'sparkle',
}

/** The icon for a route, never the same guess for every unlisted id. */
export function routeIcon(route: { id: string }): string {
  return ROUTE_ICONS[route.id] ?? 'grid'
}

export const WORKBENCH_ROUTE = SHELL_ROUTES[0]

/**
 * Meetings: a product screen added after the prototype, so it lives outside
 * `SHELL_ROUTES`. That list is frozen against the prototype manifest by
 * `routes.test.ts` (nine screens, exact markers) and the acceptance evidence
 * depends on it staying that way; a product extension must not edit it.
 */
export const MEETINGS_ROUTE: ShellRoute = {
  id: 'meetings',
  path: '/meetings',
  source: '',
  role: 'product',
  title: '会议',
  navLabel: '会议',
  navKey: 'nav.meetings',
  titleKey: 'page.meetings.title',
  breadcrumbKey: 'nav.meetings',
  group: 'primary',
  breadcrumbParent: '工作区',
  topbarActions: [],
  chrome: 'shell',
  futureTask: 'MT-04',
  marker: 'MT-04 meetings · /meetings',
}

/**
 * Channels: IM channels (DingTalk bots) feed inbound messages into real Anvil
 * sessions. It is a product extension, but it belongs in the tools menu beside
 * schedules and settings rather than in the primary sidebar.
 */
export const CHANNELS_ROUTE: ShellRoute = {
  id: 'channels',
  path: '/channels',
  source: '',
  role: 'product',
  title: '渠道',
  navLabel: '渠道',
  navKey: 'nav.channels',
  titleKey: 'page.channels.title',
  breadcrumbKey: 'nav.channels',
  group: 'tools',
  breadcrumbParent: '自动化',
  topbarActions: [],
  chrome: 'shell',
  futureTask: 'DINGTALK-IM-08',
  marker: 'DINGTALK-IM channels · /channels',
}

/**
 * Super Bot: a persistent coordinator with its own independent timeline and
 * route. Off by default. It sits in the primary sidebar at the Bot position; the
 * old Bot settings page keeps `/agents` and moves into the tools menu.
 *
 * Its chrome is `chat`: the page is a full-height chat surface that owns its
 * top edge and scrolls only its own conversation stream, like `/chat`.
 */
export const SUPERBOT_ROUTE: ShellRoute = {
  id: 'superbot',
  path: '/superbot',
  source: '',
  role: 'product',
  title: '超级 Bot',
  navLabel: '超级 Bot',
  navKey: 'nav.superbot',
  titleKey: 'page.superbot.title',
  breadcrumbKey: 'crumb.superbot',
  group: 'primary',
  breadcrumbParent: '智能体',
  topbarActions: [],
  chrome: 'chat',
  futureTask: 'SUPERBOT-UI',
  marker: 'SUPERBOT timeline · /superbot',
}

/** Routes the product adds on top of the prototype, prefix-matched. */
export const PRODUCT_ROUTES: readonly ShellRoute[] = [MEETINGS_ROUTE, CHANNELS_ROUTE, SUPERBOT_ROUTE]

export const ROUTES_BY_PATH = new Map(SHELL_ROUTES.map((route) => [route.path, route]))
export const ROUTES_BY_ID = new Map(SHELL_ROUTES.map((route) => [route.id, route]))

const AGENTS_ROUTE = ROUTES_BY_ID.get('agents') as ShellRoute

/**
 * The old Bot settings page, still at `/agents`, now reachable from the tools
 * menu. It is a navigation entry only; route resolution continues to use the
 * original prototype descriptor for `/agents`.
 */
export const AGENTS_TOOL_ROUTE: ShellRoute = {
  ...AGENTS_ROUTE,
  id: 'agents',
  navLabel: 'Bot 设置',
  navKey: 'nav.botSettings',
  role: 'product',
  source: '',
  group: 'tools',
}

const PRIMARY_WITHOUT_AGENTS = PRIMARY_ROUTES.filter((route) => route.id !== 'agents')

/**
 * The default primary sidebar list: the prototype's order, with meetings after
 * the conversation and Super Bot at the Bot position. The old Bot page is not
 * removed: it moves into the tools menu below.
 */
export const SIDE_NAV_ROUTES: readonly ShellRoute[] = [
  ...PRIMARY_WITHOUT_AGENTS.slice(0, 2),
  MEETINGS_ROUTE,
  SUPERBOT_ROUTE,
  ...PRIMARY_WITHOUT_AGENTS.slice(2),
]

/**
 * The tools menu: the prototype's tool screens in their own order, with
 * channels and the old Bot settings before settings so settings stays last.
 */
const PROTOTYPE_TOOL_ROUTES = SHELL_ROUTES.filter((route) => route.group === 'tools')
export const TOOL_ROUTES: readonly ShellRoute[] = [
  ...PROTOTYPE_TOOL_ROUTES.slice(0, -1),
  CHANNELS_ROUTE,
  AGENTS_TOOL_ROUTE,
  ...PROTOTYPE_TOOL_ROUTES.slice(-1),
]

/** The navigation before Super Bot was added, kept for the one-click fallback. */
export const LEGACY_SIDE_NAV_ROUTES: readonly ShellRoute[] = [
  ...PRIMARY_ROUTES.slice(0, 2),
  MEETINGS_ROUTE,
  ...PRIMARY_ROUTES.slice(2),
]
export const LEGACY_TOOL_ROUTES: readonly ShellRoute[] = [
  ...PROTOTYPE_TOOL_ROUTES.slice(0, -1),
  CHANNELS_ROUTE,
  ...PROTOTYPE_TOOL_ROUTES.slice(-1),
]

export function sideNavRoutes(restoreLegacy: boolean): readonly ShellRoute[] {
  return restoreLegacy ? LEGACY_SIDE_NAV_ROUTES : SIDE_NAV_ROUTES
}

export function toolRoutes(restoreLegacy: boolean): readonly ShellRoute[] {
  return restoreLegacy ? LEGACY_TOOL_ROUTES : TOOL_ROUTES
}

export const VIEWPORTS: readonly Viewport[] = [
  { name: 'mobile-compact', width: 360, height: 800, category: 'mobile', mustAvoidHorizontalScroll: true },
  { name: 'mobile-standard', width: 390, height: 844, category: 'mobile', mustAvoidHorizontalScroll: true },
  { name: 'mobile-large', width: 430, height: 932, category: 'mobile', mustAvoidHorizontalScroll: true },
  { name: 'foldable-small-tablet', width: 600, height: 960, category: 'foldable-tablet', mustAvoidHorizontalScroll: true },
  { name: 'tablet-portrait', width: 820, height: 1180, category: 'tablet', mustAvoidHorizontalScroll: true },
  { name: 'tablet-landscape', width: 1024, height: 768, category: 'tablet', mustAvoidHorizontalScroll: true },
  { name: 'laptop', width: 1366, height: 768, category: 'desktop', mustAvoidHorizontalScroll: true },
  { name: 'desktop', width: 1440, height: 900, category: 'desktop', mustAvoidHorizontalScroll: true },
  { name: 'wide', width: 1920, height: 1080, category: 'wide', mustAvoidHorizontalScroll: true },
]

export const BREAKPOINTS = {
  shellCollapse: 900,
  compact: 620,
} as const

export const DEFAULT_WINDOW = { width: 1180, height: 820, minWidth: 360, minHeight: 560 } as const

export function resolveRoute(pathname: string): ShellRoute | undefined {
  const exact = ROUTES_BY_PATH.get(pathname)
  if (exact) return exact
  // A product route owns its own subtree: `/meetings/<id>` is still the
  // meetings screen, with the same title and navigation state.
  return PRODUCT_ROUTES.find(
    (route) => pathname === route.path || pathname.startsWith(`${route.path}/`),
  )
}
