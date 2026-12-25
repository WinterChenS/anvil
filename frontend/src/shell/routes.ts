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

/** Routes the product adds on top of the prototype, prefix-matched. */
export const PRODUCT_ROUTES: readonly ShellRoute[] = [MEETINGS_ROUTE, CHANNELS_ROUTE]

/**
 * The primary sidebar list: the prototype's own order, with meetings after
 * the conversation it is a sibling of. Channels is a tool, not a primary
 * entry, so it only appears in the tools menu below.
 */
export const SIDE_NAV_ROUTES: readonly ShellRoute[] = [
  ...PRIMARY_ROUTES.slice(0, 2),
  MEETINGS_ROUTE,
  ...PRIMARY_ROUTES.slice(2),
]

/**
 * The tools menu: the prototype's tool screens in their own order, with
 * channels inserted after schedules and before settings so settings stays
 * last. Defined here because it depends on CHANNELS_ROUTE.
 */
const PROTOTYPE_TOOL_ROUTES = SHELL_ROUTES.filter((route) => route.group === 'tools')
export const TOOL_ROUTES: readonly ShellRoute[] = [
  ...PROTOTYPE_TOOL_ROUTES.slice(0, -1),
  CHANNELS_ROUTE,
  ...PROTOTYPE_TOOL_ROUTES.slice(-1),
]

export const ROUTES_BY_PATH = new Map(SHELL_ROUTES.map((route) => [route.path, route]))
export const ROUTES_BY_ID = new Map(SHELL_ROUTES.map((route) => [route.id, route]))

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
