import { Link, NavLink, useLocation, useNavigate } from 'react-router-dom'
import { useSyncExternalStore, type RefObject } from 'react'
import ChatHistoryPanel from '../pages/chat/ChatHistoryPanel'
import { useChatSample } from '../pages/chat/sampleData'
import { useChatHistory } from '../chat/ChatHistoryProvider'
import { isTauriHost } from '../host/tauri'
import { subscribeUpdates, updateSnapshot } from '../updates/store'
import { useI18n } from '../i18n/LanguageProvider'
import Icon from './Icon'
import { SIDE_NAV_ROUTES, routeIcon } from './routes'
import ToolsMenu from './ToolsMenu'
import { SHELL_SAMPLE_FIXTURE, useShellSample } from './sampleNavigation'

/**
 * Messages kept verbatim when a session is compacted from the sidebar.
 *
 * The last exchange, not the last four: most conversations here are short, and
 * `keep_last = 4` on a four-message session is "nothing to compact" — the action
 * looked broken because there was nothing for it to do.
 */
const COMPACT_KEEP_LAST = 2

export default function Sidebar({
  onOpenSearch,
  searchButtonRef,
}: {
  onOpenSearch: () => void
  searchButtonRef: RefObject<HTMLButtonElement | null>
}) {
  const { t } = useI18n()
  const update = useSyncExternalStore(subscribeUpdates, updateSnapshot)
  const pendingUpdate = update.status === 'available' ? update.check?.available ?? null : null
  const location = useLocation()
  const navigate = useNavigate()
  const chatSample = useChatSample()
  const history = useChatHistory()
  const shellSample = useShellSample()
  const agentsSample =
    location.pathname === '/__sample/agents' || new URLSearchParams(location.search).get('sample') === 'agents'
  const skillsSample =
    location.pathname === '/__sample/skills' || new URLSearchParams(location.search).get('sample') === 'skills'
  const mcpSample =
    location.pathname === '/__sample/mcp' || new URLSearchParams(location.search).get('sample') === 'mcp'

  // The "对话" nav entry means "start a conversation", not "go back to the one
  // I left". Reopening the previous session made a click on a navigation item
  // feel like it did nothing when that session was already on screen; the
  // history list right below is where resuming belongs.
  //
  // No `navigate` here: the NavLink already pushes `/chat`, and adding a second
  // push put two entries in the history for one click (browser back then stayed
  // on the chat route).
  const onPrimaryNav = (routeId: string) => {
    if (routeId !== 'chat' || chatSample || shellSample) return
    history.startNew()
  }

  // A new conversation is a state of the chat page, so the shell asks for it the
  // same way it asks for a session.
  const startNewChat = () => {
    history.startNew()
    if (location.pathname !== '/chat') navigate('/chat')
  }
  const newChatEnabled = chatSample || isTauriHost()

  return (
    <aside className="sidebar" id="sidebar">
      {/* The wordmark image was 132px wide and 42px tall: it read as a banner
          above the navigation rather than as its heading. The mark plus the
          name does the same job in one 27px line. */}
      <Link className="brand" to="/" aria-label="Anvil">
        <img className="brand-mark-img" src="/brand-mark.png" alt="" aria-hidden="true" />
        <span className="brand-word" aria-hidden="true">
          Anvil
        </span>
      </Link>

      {/* Search lives here now that the topbar is gone. It keeps the nav row's
          shape so it reads as part of the sidebar rather than a floating icon.
          Ctrl/Cmd+K still opens it from anywhere; the hint is deliberately not
          drawn — it crowded the row and read as chrome next to the nav items. */}
      <button
        type="button"
        id="sidebar-search"
        ref={searchButtonRef}
        className="nav-item sidebar-search"
        aria-label={t('topbar.search')}
        onClick={onOpenSearch}
      >
        <Icon name="search" size={15} />
        <span>{t('topbar.search')}</span>
      </button>

      {/* Starting a conversation is a primary action, so it sits in the fixed
          top row instead of inside the scrolling history: the panel keeps its
          copy of it for the drawer variant only (see shell.css). */}
      <button
        type="button"
        id="sidebar-new-chat"
        className="nav-item sidebar-new-chat"
        data-testid="sidebar-new-chat"
        aria-label={t('chat.history.newChat')}
        title={newChatEnabled ? t('chat.history.newChat') : t('chat.action.unavailable')}
        disabled={!newChatEnabled}
        onClick={startNewChat}
      >
        <Icon name="plus" size={15} />
        <span>{t('chat.history.newChat')}</span>
      </button>

      <div className="nav-group">
        <div className="nav-label">{t('nav.group.start')}</div>
        {SIDE_NAV_ROUTES.map((route) => {
          const count = shellSample && route.id === 'chat' ? SHELL_SAMPLE_FIXTURE.chatCount : null
          return (
            <NavLink
              key={route.id}
              id={`nav-${route.id}`}
              to={route.path}
              onClick={() => onPrimaryNav(route.id)}
              className={({ isActive }) => `nav-item${isActive || (chatSample && route.id === 'chat') || (agentsSample && route.id === 'agents') || (skillsSample && route.id === 'skills') || (mcpSample && route.id === 'mcp') ? ' is-active' : ''}`}
              aria-label={count === null ? t(route.navKey) : t('sample.nav.chat', { count })}
              data-nav-entry
              data-route-path={route.path}
              data-group={route.group}
            >
              <Icon name={routeIcon(route)} size={15} />
              <span>{t(route.navKey)}</span>
              {count === null ? null : (
                <span className="nav-count" data-testid="nav-count-chat">
                  {count}
                </span>
              )}
            </NavLink>
          )
        })}
      </div>

      <ToolsMenu sample={shellSample} />

      {/* The conversation list belongs to the window, not to one route. It used
          to render only while `/chat` was open, so every other page hid the
          history — and with it the only way back into a conversation. The rows
          are the same shared ledger; `open` navigates to the chat route. */}
      <ChatHistoryPanel
        sample={chatSample}
        live={
          chatSample || !isTauriHost()
            ? undefined
            : {
                sessions: history.sessions,
                projects: history.projects,
                activeId: history.activeId,
                runningId: history.runningId,
                onOpen: history.open,
                onNew: startNewChat,
                onRename: (id, title) => void history.rename(id, title),
                onPin: (id) => {
                  const row = history.sessions.find((session) => session.id === id)
                  void history.setPinned(id, !(row?.pinned ?? false))
                },
                onArchive: (id) => void history.setArchived(id, true),
                onDelete: (id) => void history.remove(id),
                onFork: (id) => void history.fork(id),
                onCompact: (id) => void history.compact(id, COMPACT_KEEP_LAST),
                onDetach: (id) => void history.detach(id),
                onUnarchive: (id) => void history.setArchived(id, false),
                notice: history.notice,
                showArchived: history.showArchived,
                onToggleArchived: () => history.setShowArchived(!history.showArchived),
              }
        }
      />

      <div className="sidebar-foot">
        {/* Workspace and runtime state, the two things the reader needs from
            every screen. The workbench no longer repeats either of them. */}
        <div className="runtime-mini" aria-label={t('runtime.title')}>
          <span className="runtime-mini-icon" aria-hidden="true">
            π
          </span>
          <span>
            <b>{t('runtime.title')}</b>
            <small>
              <i aria-hidden="true" />
              {t('runtime.status.unknown')}
            </small>
          </span>
        </div>
        <div className="user-chip" aria-label={t('user.name')}>
          <span className="avatar" aria-hidden="true">
            A
          </span>
          <span className="user-chip-copy">
            <span className="user-chip-name">{t('user.name')}</span>
            <span className="user-chip-plan">{t('user.plan')}</span>
          </span>
        </div>
        {/* Discovered by the background check, so it is visible from wherever
            the reader is — the settings card is not a place anyone visits
            daily. */}
        {pendingUpdate ? (
          <button
            type="button"
            className="sidebar-update"
            data-testid="sidebar-update"
            onClick={() => navigate('/settings#general')}
          >
            <span className="sidebar-update-dot" aria-hidden="true" />
            <span>{t('settings.update.badge', { version: pendingUpdate.version })}</span>
          </button>
        ) : null}
      </div>
    </aside>
  )
}
