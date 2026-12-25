import { BrowserRouter, Route, Routes, useLocation } from 'react-router-dom'
import { lazy, Suspense, useEffect, type ReactNode } from 'react'
import { LanguageProvider, useI18n } from './i18n/LanguageProvider'
import SettingsPage from './pages/settings/SettingsPage'
import WorkbenchPage from './pages/workbench/WorkbenchPage'
import ChatPage from './pages/chat/ChatPage'
import AgentsPage from './pages/agents/AgentsPage'
import SkillsPage from './pages/skills/SkillsPage'
import McpPage from './pages/mcp/McpPage'
import ConnectorsPage from './pages/connectors/ConnectorsPage'
import SchedulesPage from './pages/schedules/SchedulesPage'
import LibraryPage from './pages/library/LibraryPage'
import MeetingsPage from './pages/meetings/MeetingsPage'
import RecordPage from './pages/meetings/RecordPage'
import MeetingDetailPage from './pages/meetings/MeetingDetailPage'
import ChannelsPage from './pages/channels/ChannelsPage'
import { ThemeProvider } from './preferences/ThemeProvider'
import PagePlaceholder from './shell/PagePlaceholder'
import Shell from './shell/Shell'
import { SHELL_ROUTES, WORKBENCH_ROUTE } from './shell/routes'
import { installInputSanitizer } from './shell/inputSanitizer'
import { GlobalTextContextMenu } from './shell/GlobalTextContextMenu'

// Super Bot has its own lazy-loaded page, separate from the normal chat and
// Bot pages, so visiting it does not bundle its timeline into the normal chat.
const SuperbotPage = lazy(() => import('./pages/superbot/SuperbotPage'))

function PageLoading() {
  const { t } = useI18n()
  return (
    <div className="sb-route-loading" role="status" data-testid="superbot-route-loading">
      {t('superbot.loading')}
    </div>
  )
}

function FallbackPage() {
  const { pathname } = useLocation()
  return <PagePlaceholder route={WORKBENCH_ROUTE} fallbackPath={pathname} />
}

function RootPage() {
  const { search } = useLocation()
  const sample = new URLSearchParams(search).get('sample')
  return sample === 'chat' ? <ChatPage /> : sample === 'agents' ? <AgentsPage /> : sample === 'skills' ? <SkillsPage /> : sample === 'mcp' ? <McpPage /> : sample === 'connectors' ? <ConnectorsPage /> : sample === 'schedules' ? <SchedulesPage /> : sample === 'library' ? <LibraryPage /> : sample === 'settings' ? <SettingsPage /> : <WorkbenchPage />
}

/** Theme + language, the two providers every screen sits inside. */
function AppProviders({ children }: { children: ReactNode }) {
  useEffect(() => installInputSanitizer(), [])
  return (
    <ThemeProvider>
      <LanguageProvider>
        {children}
        <GlobalTextContextMenu />
      </LanguageProvider>
    </ThemeProvider>
  )
}

function RoutesTree() {
  return (
    <Routes>
      <Route element={<Shell />}>
        {SHELL_ROUTES.map((route) => (
          <Route
            key={route.path}
            path={route.path}
            element={
              route.id === 'settings' ? (
                <SettingsPage />
              ) : route.id === 'workbench' ? (
                <RootPage />
              ) : route.id === 'chat' ? (
                <ChatPage />
              ) : route.id === 'agents' ? (
                <AgentsPage />
              ) : route.id === 'skills' ? (
                <SkillsPage />
              ) : route.id === 'mcp' ? (
                <McpPage />
              ) : route.id === 'connectors' ? (
                <ConnectorsPage />
              ) : route.id === 'schedules' ? (
                <SchedulesPage />
              ) : route.id === 'library' ? (
                <LibraryPage />
              ) : (
                <PagePlaceholder route={route} />
              )
            }
          />
        ))}
        {/* Product screens, added after the prototype: `/meetings` is the
            list and recorder, `/meetings/:meetingId` one meeting. */}
        <Route path="/meetings" element={<RecordPage />} />
        <Route path="/meetings/history" element={<MeetingsPage />} />
        <Route path="/meetings/:meetingId" element={<MeetingDetailPage />} />
        {/* IM channels: inbound DingTalk bot conversations feed real chats. */}
        <Route path="/channels" element={<ChannelsPage />} />
        {/* Super Bot: an independent timeline, lazily loaded, at its own URL. */}
        <Route
          path="/superbot"
          element={
            <Suspense fallback={<PageLoading />}>
              <SuperbotPage />
            </Suspense>
          }
        />
        <Route path="/__sample/workbench" element={<WorkbenchPage />} />
        <Route path="/__sample/chat" element={<ChatPage />} />
        <Route path="/__sample/agents" element={<AgentsPage />} />
        <Route path="/__sample/skills" element={<SkillsPage />} />
        <Route path="/__sample/mcp" element={<McpPage />} />
        <Route path="/__sample/connectors" element={<ConnectorsPage />} />
        <Route path="/__sample/schedules" element={<SchedulesPage />} />
        <Route path="/__sample/library" element={<LibraryPage />} />
        <Route path="/__sample/settings" element={<SettingsPage />} />
        <Route path="*" element={<FallbackPage />} />
      </Route>
    </Routes>
  )
}

/** Routes with their providers — what tests and pages mount. */
export function AppRoutes() {
  return (
    <AppProviders>
      <RoutesTree />
    </AppProviders>
  )
}

export default function App() {
  return (
    <BrowserRouter>
      <AppProviders>
        <RoutesTree />
      </AppProviders>
    </BrowserRouter>
  )
}
