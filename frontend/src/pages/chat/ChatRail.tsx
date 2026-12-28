import { useEffect, useRef, useState } from 'react'
import type { BrowserTabInfo, RailExec, RailView } from '../../chat/client'
import { NATIVE_SURFACE_ATTRIBUTES, nativeSurfaceOccluded } from '../../chat/nativeSurface'
import { useI18n } from '../../i18n/LanguageProvider'
import { formatTokenAmount } from '../../format/tokens'
import { invokeHost } from '../../host/tauri'
import Icon from '../../shell/Icon'
import { browserPaneMode } from './browserPane'
import { FilePreviewPane } from './FilePreviewPane'
import { sampleChat } from './sampleData'

export type RailTab = 'browser' | 'artifacts' | 'sources' | 'exec' | 'file'

type TabEntry = {
  id: RailTab
  icon: string
  key: 'chat.rail.browser' | 'chat.rail.artifacts' | 'chat.rail.sources' | 'chat.rail.exec' | 'chat.rail.preview'
}

const TABS: TabEntry[] = [
  { id: 'browser', icon: 'globe', key: 'chat.rail.browser' },
  { id: 'artifacts', icon: 'file', key: 'chat.rail.artifacts' },
  { id: 'sources', icon: 'link', key: 'chat.rail.sources' },
  { id: 'exec', icon: 'terminal', key: 'chat.rail.exec' },
]

/** The tab a file opens into: it exists only while a file is open. */
const PREVIEW_TAB: TabEntry = { id: 'file', icon: 'file', key: 'chat.rail.preview' }

/** What the live rail needs from the page. */
export interface RailLive {
  view: RailView | null
  /** A turn is in flight: a call without a result is pending, not lost. */
  running: boolean
  /** Show one written file in place instead of leaving the pane. */
  onPreview?: (path: string) => void
  /** The file open in the pane, if any: it owns the preview tab. */
  preview?: {
    /**
     * The session whose project the path is read against. Absent for a path the
     * answer named, which is absolute and may sit outside any project.
     */
    sessionId?: string
    path: string
    onClose: () => void
  }
  /**
   * The embedded browser: a real webview the app places over the pane.
   *
   * The object must keep its identity across renders. It is a dependency of the
   * effect that reports the pane's rect, and a fresh object on every render
   * made that effect clean up (park the page off-screen) and re-report — which
   * is exactly what "the page keeps flickering" looked like. The address lives
   * beside it in {@link RailLive.browserUrl} because addresses do change.
   */
  browser?: {
    open: (url: string) => void
    close: () => void
    action: (method: 'back' | 'forward' | 'reload') => void
    bounds: (rect: { x: number; y: number; w: number; h: number }) => void
    /** Move the page by `dy` pixels, for a wheel the app received instead. */
    scroll: (dy: number) => void
  }
  /** The address the pane holds, for the address bar. */
  browserUrl?: string
  /** The pane browser's tab strip; absent in older hosts and iframe tests. */
  browserTabs?: BrowserTabInfo[]
  /** Which tab the host says is active, when it reports a strip. */
  browserActiveId?: string | null
  onBrowserTabNew?: () => void
  onBrowserTabSelect?: (id: string) => void
  onBrowserTabClose?: (id: string) => void
  /**
   * Send the reader back to the turn a row came from.
   *
   * `turn` is the 1-based index the row already prints. It is the fallback
   * when the run id has no element yet — a turn that is still starting has a
   * stored run id but the bubble on screen is the optimistic one.
   */
  onTurn: (runId: string, turn?: number) => void
}

export default function ChatRail({
  sample,
  live,
  open,
  tab,
  onTab,
  onClose,
  onNotice,
  onResize,
  width,
}: {
  sample: boolean
  live?: RailLive
  open: boolean
  tab: RailTab
  onTab: (tab: RailTab) => void
  onClose: () => void
  onNotice: (message: string) => void
  /** Drag on the left edge resizes the pane. */
  onResize: (width: number) => void
  /** Current width in pixels, owned by the page. */
  width: number
}) {
  const { t } = useI18n()
  const view = live?.view ?? null
  const tabs = live?.preview ? [PREVIEW_TAB, ...TABS] : TABS
  const counts = sample
    ? { browser: 0, artifacts: 3, sources: 4, exec: 0, file: 0 }
    : {
        browser: view?.browser.state === 'local' ? 1 : 0,
        artifacts: view?.artifacts.length ?? 0,
        // "引用" is the pane's whole subject: the attached files and the cited
        // URLs, so the number on the tab is what the pane lists.
        sources: (view?.references.length ?? 0) + (view?.sources.length ?? 0),
        exec: view?.exec.length ?? 0,
        file: live?.preview ? 1 : 0,
      }

  return (
    <aside
      id="chat-rail"
      data-testid="chat-rail"
      className={`chat-rail${open ? ' is-open' : ''}`}
      aria-label={t('chat.rail.label')}
    >
      <div className="chat-rail-handle" aria-hidden="true">
        <span />
      </div>
      <RailResizer width={width} onResize={onResize} />

      <div className="chat-rail-head">
        <div
          // Five tabs do not fit a 400px pane: the labels stay, the icons go,
          // rather than clipping the last one in half.
          className={`chat-rail-tabs${tabs.length > TABS.length ? ' is-crowded' : ''}`}
          role="tablist"
          aria-label={t('chat.rail.label')}
        >
          {tabs.map((entry) => (
            <button
              key={entry.id}
              type="button"
              role="tab"
              id={`chat-rail-tab-${entry.id}`}
              aria-selected={tab === entry.id}
              aria-controls={`chat-rail-pane-${entry.id}`}
              className={`chat-rail-tab${tab === entry.id ? ' is-active' : ''}`}
              onClick={() => onTab(entry.id)}
            >
              <Icon name={entry.icon} size={13} />
              <span>{t(entry.key, { count: counts[entry.id] })}</span>
            </button>
          ))}
        </div>
        <button type="button" className="chat-iconbtn" aria-label={t('chat.rail.close')} onClick={onClose}>
          <Icon name="x" size={14} />
        </button>
      </div>

      <div className="chat-rail-body">
        {!sample && !view && tab !== 'browser' && tab !== 'file' ? (
          <div className="chat-rail-empty" data-testid="chat-rail-pending">
            <Icon name="panel" size={20} />
            {/* A turn in flight has data on the way; saying "no data" then is a
                claim about the conversation, not about the read. */}
            <p>{live?.running ? t('chat.rail.loading') : t('chat.rail.empty')}</p>
          </div>
        ) : null}

        {!sample && view && tab === 'exec' ? (
          <div role="tabpanel" id="chat-rail-pane-exec" aria-labelledby="chat-rail-tab-exec" className="chat-rail-pane">
            <LiveExec view={view} running={live?.running ?? false} onTurn={live?.onTurn} />
          </div>
        ) : null}

        {!sample && view && tab === 'artifacts' ? (
          <div role="tabpanel" id="chat-rail-pane-artifacts" aria-labelledby="chat-rail-tab-artifacts" className="chat-rail-pane">
            <LiveArtifacts view={view} onTurn={live?.onTurn} onPreview={live?.onPreview} />
          </div>
        ) : null}

        {!sample && view && tab === 'sources' ? (
          <div role="tabpanel" id="chat-rail-pane-sources" aria-labelledby="chat-rail-tab-sources" className="chat-rail-pane">
            <LiveSources view={view} onTurn={live?.onTurn} />
          </div>
        ) : null}

        {!sample && live?.preview && tab === 'file' ? (
          <div
            role="tabpanel"
            id="chat-rail-pane-file"
            aria-labelledby="chat-rail-tab-file"
            className="chat-rail-pane is-fill"
          >
            <FilePreviewPane
              sessionId={live.preview.sessionId}
              path={live.preview.path}
              onClose={live.preview.onClose}
            />
          </div>
        ) : null}

        {!sample && tab === 'browser' ? (
          <div
            role="tabpanel"
            id="chat-rail-pane-browser"
            aria-labelledby="chat-rail-tab-browser"
            className="chat-rail-pane is-browser"
          >
            <LiveBrowser
              view={view}
              browser={live?.browser}
              url={live?.browserUrl ?? ''}
              browserTabs={live?.browserTabs}
              browserActiveId={live?.browserActiveId}
              onTabNew={live?.onBrowserTabNew}
              onTabSelect={live?.onBrowserTabSelect}
              onTabClose={live?.onBrowserTabClose}
            />
          </div>
        ) : null}

        {sample && tab === 'browser' ? (
          <div role="tabpanel" id="chat-rail-pane-browser" aria-labelledby="chat-rail-tab-browser" className="chat-rail-pane">
            <div className="chat-browser">
              <div className="chat-browser-chrome">
                <span className="chat-browser-dots" aria-hidden="true">
                  <i />
                  <i />
                  <i />
                </span>
                <span className="chat-browser-url">
                  <Icon name="file" size={10} />
                  {sampleChat.rail.browser.url}
                </span>
              </div>
              <div className="chat-browser-page">
                <h4>{sampleChat.rail.browser.title}</h4>
                <div className="chat-browser-meta">{sampleChat.rail.browser.meta}</div>
                <p>
                  <strong>1. 影响面</strong>
                </p>
                <p>{sampleChat.rail.browser.paragraphs[0]}</p>
                <hr />
                <p>
                  <strong>2. 分阶段上线</strong>
                </p>
                <p>{sampleChat.rail.browser.paragraphs[1]}</p>
                <hr />
                <p>
                  <strong>3. 回滚</strong>
                </p>
                <p>{sampleChat.rail.browser.paragraphs[2]}</p>
                <p className="chat-browser-preview">{t('chat.rail.browser.preview')}</p>
              </div>
              <div className="chat-browser-actions">
                <button type="button" className="chat-btn chat-btn-sm" onClick={() => onNotice(t('chat.notice.rail'))}>
                  <Icon name="external" size={12} />
                  {t('chat.rail.browser.open')}
                </button>
                <button type="button" className="chat-btn chat-btn-sm" onClick={() => onNotice(t('chat.notice.copy'))}>
                  <Icon name="copy" size={12} />
                  {t('chat.rail.browser.copy')}
                </button>
                <span className="mono chat-browser-rendered">{t('chat.rail.browser.rendered', { time: '16:09' })}</span>
              </div>
            </div>
          </div>
        ) : null}

        {sample && tab === 'artifacts' ? (
          <div role="tabpanel" id="chat-rail-pane-artifacts" aria-labelledby="chat-rail-tab-artifacts" className="chat-rail-pane">
            <div className="chat-rail-section-head">
              <span>{t('chat.rail.artifacts.heading', { count: 3 })}</span>
              <button type="button" className="chat-btn chat-btn-sm chat-btn-ghost" onClick={() => onNotice(t('chat.rail.artifacts.notice'))}>
                <Icon name="arrowLeft" size={11} />
                {t('chat.rail.artifacts.return')}
              </button>
            </div>
            {sampleChat.rail.artifacts.map((artifact) => (
              <button
                key={artifact.name}
                type="button"
                className="chat-file-row"
                data-turn={artifact.turn}
                onClick={() => onNotice(t('chat.rail.artifacts.notice'))}
              >
                <span className="chat-file-ext">{artifact.ext}</span>
                <span className="chat-file-main">
                  <span className="chat-file-name">{artifact.name}</span>
                  <span className="chat-file-sub">{artifact.meta}</span>
                </span>
                <span className={`chat-badge ${artifact.status === 'pending' ? 'chat-tone-warn' : 'chat-tone-success'}`}>
                  {artifact.status === 'pending' ? t('chat.rail.artifacts.pending') : t('chat.rail.artifacts.saved')}
                </span>
              </button>
            ))}
            <div className="chat-rail-foot">
              <span>{t('chat.rail.artifacts.foot')}</span>
              <button type="button" className="chat-btn chat-btn-sm chat-btn-ghost" onClick={() => onNotice(t('chat.rail.artifacts.notice'))}>
                {t('chat.rail.artifacts.library')}
              </button>
            </div>
          </div>
        ) : null}

        {sample && tab === 'sources' ? (
          <div role="tabpanel" id="chat-rail-pane-sources" aria-labelledby="chat-rail-tab-sources" className="chat-rail-pane">
            <div className="chat-rail-section-head">
              <span>{t('chat.rail.sources.heading', { count: 4 })}</span>
            </div>
            {sampleChat.rail.sources.map((source) => (
              <article key={source.num} className="chat-source">
                <div className="chat-source-head">
                  <span className="chat-source-num">{source.num}</span>
                  <span className="chat-source-title">{source.title}</span>
                </div>
                <div className="chat-source-url">{source.url}</div>
                <div className="chat-source-snippet">{source.snippet}</div>
              </article>
            ))}
            <div className="chat-rail-foot">
              <span>{t('chat.rail.sources.foot', { count: 3 })}</span>
              <button type="button" className="chat-btn chat-btn-sm chat-btn-ghost" onClick={() => onNotice(t('chat.notice.export'))}>
                {t('chat.rail.sources.export')}
              </button>
            </div>
          </div>
        ) : null}

        {sample && tab === 'exec' ? (
          <div role="tabpanel" id="chat-rail-pane-exec" aria-labelledby="chat-rail-tab-exec" className="chat-rail-pane">
            <div className="chat-rail-section-head">
              <span>{t('chat.rail.exec.heading', { count: 5 })}</span>
            </div>
            {sampleChat.rail.exec.map((row) => (
              <div key={row.name} className="chat-exec-row">
                <span className="chat-exec-time">{row.time}</span>
                <div>
                  <div className="chat-exec-name">{row.name}</div>
                  <div className="chat-exec-sub">{row.sub}</div>
                </div>
                {row.status === 'done' ? <span className="chat-badge chat-tone-success">{t('chat.rail.exec.done')}</span> : null}
                {row.status === 'pending' ? <span className="chat-badge chat-tone-warn">{t('chat.rail.exec.pending')}</span> : null}
                {row.status === 'paused' ? <span className="chat-badge">{t('chat.rail.exec.paused')}</span> : null}
              </div>
            ))}
            <div className="chat-rail-section-head">{t('chat.rail.exec.usage')}</div>
            <div className="chat-usage-card">
              <div>
                <span>{t('chat.rail.exec.input')}</span>
                <b>{sampleChat.rail.usage.input}</b>
              </div>
              <div>
                <span>{t('chat.rail.exec.output')}</span>
                <b>{sampleChat.rail.usage.output}</b>
              </div>
              <div>
                <span>{t('chat.rail.exec.cache')}</span>
                <b>{sampleChat.rail.usage.cache}</b>
              </div>
              <div>
                <span>{t('chat.rail.exec.cost')}</span>
                <b>{sampleChat.rail.usage.cost}</b>
              </div>
            </div>
          </div>
        ) : null}
      </div>
    </aside>
  )
}

/** Execution: one row per tool call, each one pointing at its turn. */
function LiveExec({
  view,
  running,
  onTurn,
}: {
  view: RailView
  running: boolean
  onTurn?: (runId: string, turn?: number) => void
}) {
  const { t } = useI18n()
  return (
    <>
      <div className="chat-rail-section-head">
        <span>{t('chat.rail.exec.heading', { count: view.exec.length })}</span>
      </div>
      {view.exec.length === 0 ? (
        <div className="chat-rail-hint" data-testid="chat-rail-exec-empty">
          {t('chat.rail.exec.empty')}
        </div>
      ) : (
        view.exec.map((row) => (
          <button
            key={`${row.runId}:${row.seq}`}
            type="button"
            className="chat-exec-row is-button"
            data-testid="chat-rail-exec"
            data-turn={row.turn}
            data-run={row.runId}
            data-status={row.status}
            onClick={() => onTurn?.(row.runId, row.turn)}
          >
            <span className="chat-exec-time">{timeOf(row.at)}</span>
            <div>
              <div className="chat-exec-name">
                {row.tool}
                <span className="chat-exec-turn">{t('chat.rail.exec.turn', { turn: row.turn })}</span>
              </div>
              <div className="chat-exec-sub">{row.label}</div>
            </div>
            <ExecBadge status={row.status} running={running} />
          </button>
        ))
      )}
      {view.turns.length > 0 ? <div className="chat-rail-section-head">{t('chat.rail.exec.usage')}</div> : null}
      {view.turns.length > 0 ? (
        <div className="chat-usage-card" data-testid="chat-rail-usage">
          <div>
            <span>{t('chat.rail.exec.turns')}</span>
            <b>{view.turns.length}</b>
          </div>
          <div>
            <span>{t('chat.rail.exec.input')}</span>
            <b>{view.usage ? compact(view.usage.input) : t('chat.rail.exec.noUsage')}</b>
          </div>
          <div>
            <span>{t('chat.rail.exec.output')}</span>
            <b>{view.usage ? compact(view.usage.output) : t('chat.rail.exec.noUsage')}</b>
          </div>
          <div>
            <span>{t('chat.rail.exec.cache')}</span>
            <b>{view.usage ? compact(view.usage.cacheRead) : t('chat.rail.exec.noUsage')}</b>
          </div>
          <div>
            <span>{t('chat.rail.exec.cost')}</span>
            <b>{view.usage && view.usage.cost > 0 ? `$${view.usage.cost.toFixed(4)}` : t('chat.rail.exec.noUsage')}</b>
          </div>
        </div>
      ) : null}
      {view.outsidePaths > 0 ? (
        <div className="chat-rail-hint" data-testid="chat-rail-outside">
          {t('chat.rail.exec.outside', { count: view.outsidePaths })}
        </div>
      ) : null}
    </>
  )
}

function ExecBadge({ status, running }: { status: RailExec['status']; running: boolean }) {
  const { t } = useI18n()
  if (status === 'running' && !running) {
    // A call that never got a result because the process went away.
    return <span className="chat-badge chat-tone-warn">{t('chat.rail.exec.noresult')}</span>
  }
  if (status === 'running') {
    return <span className="chat-badge">{t('chat.rail.exec.running')}</span>
  }
  if (status === 'failed') {
    return <span className="chat-badge chat-tone-danger">{t('chat.rail.exec.failed')}</span>
  }
  if (status === 'no_result') {
    return <span className="chat-badge chat-tone-warn">{t('chat.rail.exec.noresult')}</span>
  }
  return <span className="chat-badge chat-tone-success">{t('chat.rail.exec.done')}</span>
}

/** Artifacts: real files. A click opens the file; the small button returns
 *  to the turn that wrote it. */
function LiveArtifacts({
  view,
  onTurn,
  onPreview,
}: {
  view: RailView
  onTurn?: (runId: string, turn?: number) => void
  onPreview?: (path: string) => void
}) {
  const { t } = useI18n()
  return (
    <>
      <div className="chat-rail-section-head">
        <span>{t('chat.rail.artifacts.heading', { count: view.artifacts.length })}</span>
      </div>
      {view.artifacts.length === 0 ? (
        <div className="chat-rail-hint" data-testid="chat-rail-artifacts-empty">
          {t('chat.rail.artifacts.empty')}
        </div>
      ) : (
        view.artifacts.map((artifact) => (
          <div key={artifact.path} className="chat-file-row is-artifact" data-testid="chat-rail-artifact" data-turn={artifact.turn} data-run={artifact.runId}>
            <button
              type="button"
              className="chat-file-open"
              title={artifact.path}
              data-testid="chat-rail-artifact-open"
              onClick={() => onPreview?.(artifact.path)}
            >
              <span className="chat-file-ext">{(artifact.ext || 'file').slice(0, 4)}</span>
              <span className="chat-file-main">
                <span className="chat-file-name">{artifact.relative}</span>
                <span className="chat-file-sub">
                  {t('chat.rail.artifacts.turn', { turn: artifact.turn })} · {size(artifact.bytes)}
                </span>
              </span>
            </button>
            <button
              type="button"
              className="chat-file-return"
              data-testid="chat-rail-artifact-return"
              title={t('chat.rail.artifacts.return')}
              aria-label={t('chat.rail.artifacts.return')}
              onClick={() => onTurn?.(artifact.runId, artifact.turn)}
            >
              <Icon name="branch" size={11} />
            </button>
          </div>
        ))
      )}
      <div className="chat-rail-foot">
        <span>{t('chat.rail.artifacts.confined')}</span>
      </div>
    </>
  )
}

/** Sources: the files the reader attached, then the URLs an answer cited. */
function LiveSources({ view, onTurn }: { view: RailView; onTurn?: (runId: string, turn?: number) => void }) {
  const { t } = useI18n()
  const references = view.references ?? []
  const sources = view.sources ?? []
  return (
    <>
      <div className="chat-rail-section-head">
        <span>{t('chat.rail.references.heading', { count: references.length })}</span>
      </div>
      {references.length === 0 ? (
        <div className="chat-rail-hint" data-testid="chat-rail-references-empty">
          {t('chat.rail.references.empty')}
        </div>
      ) : (
        references.map((reference) => {
          // One line of facts under the name, not a row of badges: the rail can
          // be 200px wide, and badges there squeezed the file name to "a…".
          const facts = [
            reference.turn > 0 ? t('chat.rail.artifacts.turn', { turn: reference.turn }) : '',
            reference.kind === 'dir' ? t('chat.rail.references.dir') : size(reference.bytes),
            reference.touches > 1 ? t('chat.rail.references.reused', { count: reference.touches }) : '',
            reference.truncated ? t('chat.rail.references.truncated') : '',
            reference.outsideRoot ? t('chat.rail.references.outside') : '',
          ].filter(Boolean)
          return (
            <div
              key={reference.path}
              className="chat-file-row chat-ref-row"
              data-testid="chat-rail-reference"
              data-kind={reference.kind}
              data-turn={reference.turn}
              title={reference.path.replace(/^\\\\\?\\/, '')}
            >
              <span className="chat-file-ext">{referenceBadge(reference)}</span>
              <span className="chat-file-main">
                <span className="chat-file-name">{reference.label}</span>
                <span className={`chat-file-sub${reference.outsideRoot ? ' is-outside' : ''}`}>
                  {facts.join(' · ')}
                </span>
              </span>
              {reference.turn > 0 && onTurn ? (
                <button
                  type="button"
                  className="chat-btn chat-btn-sm chat-btn-ghost chat-ref-go"
                  onClick={() => onTurn(reference.runId, reference.turn)}
                >
                  {t('chat.rail.turnGo')}
                </button>
              ) : null}
            </div>
          )
        })
      )}
      <div className="chat-rail-section-head">
        <span>{t('chat.rail.sources.heading', { count: sources.length })}</span>
      </div>
      {sources.length === 0 ? (
        <div className="chat-rail-hint" data-testid="chat-rail-sources-empty">
          {t('chat.rail.sources.empty')}
        </div>
      ) : (
        sources.map((source) => (
          <button
            key={source.url}
            type="button"
            className="chat-source is-button"
            data-testid="chat-rail-source"
            data-number={source.number}
            data-run={source.runId}
            onClick={() => onTurn?.(source.runId, source.turn)}
          >
            <div className="chat-source-head">
              <span className="chat-source-num">{source.number}</span>
              <span className="chat-source-title">{source.host}</span>
              <span className="chat-source-turn">{t('chat.rail.sources.turn', { turn: source.turn })}</span>
            </div>
            <div className="chat-source-url">{source.url}</div>
          </button>
        ))
      )}
    </>
  )
}

/** The two-letter badge above a reference row. */
function referenceBadge(reference: { kind: string; label: string }): string {
  if (reference.kind === 'dir') return 'DIR'
  if (reference.kind === 'skill') return 'SKL'
  if (reference.kind === 'image') return 'IMG'
  const dot = reference.label.lastIndexOf('.')
  const ext = dot > 0 ? reference.label.slice(dot + 1) : ''
  return (ext || 'file').slice(0, 4).toUpperCase()
}

/** The label a tab shows: its title, else its host/path, else "untitled". */
function tabLabel(tab: BrowserTabInfo, untitled: string): string {
  const title = tab.title.trim()
  if (title) return title
  const raw = tab.url.trim()
  if (raw && raw !== 'about:blank') {
    try {
      const parsed = new URL(raw)
      if (parsed.hostname) return parsed.hostname
      const path = parsed.pathname.replace(/\/+$/, '')
      if (path && path !== 'blank') {
        const parts = path.split('/').filter(Boolean)
        return parts[parts.length - 1] ?? path
      }
    } catch {
      return raw
    }
    return raw
  }
  return untitled
}

/** Browser: a real webview, or the local page this build read from the project.
 *
 *  A frame cannot show most of the web — a site may refuse to be embedded — so
 *  a typed address opens the native view instead. The view is placed by the
 *  host over `chat-browser-view`, which is why this component reports its rect
 *  whenever it moves: the pane is DOM, the page on top of it is WebView2. */
export function LiveBrowser({
  view,
  browser,
  url,
  browserTabs,
  browserActiveId,
  onTabNew,
  onTabSelect,
  onTabClose,
}: {
  /** Null when no conversation is open: the browser still works, it just has
   *  no page the project produced to show. */
  view: RailView | null
  browser?: RailLive['browser']
  url: string
  browserTabs?: BrowserTabInfo[]
  browserActiveId?: string | null
  onTabNew?: () => void
  onTabSelect?: (id: string) => void
  onTabClose?: (id: string) => void
}) {
  const { t } = useI18n()
  const viewRef = useRef<HTMLDivElement>(null)
  const [draft, setDraft] = useState(url)
  const [showLocal, setShowLocal] = useState(true)
  /**
   * Whether an IME is building a word in the address bar.
   *
   * The composer learned this the hard way: writing the field back while a
   * composition is open turns the word into stray characters (and pressing
   * Enter sends half of it). A controlled input must keep its state in sync
   * with the composition — which `onChange` does — but nothing else may write
   * the field, and no key may be acted on, until the IME is done.
   */
  const composing = useRef(false)
  // A platform that cannot float a native view embeds the page in a frame
  // instead — and then there is no rect to report and no native command to
  // call. Everything below branches on this one flag.
  const framed = browserPaneMode() === 'iframe'

  useEffect(() => {
    // An address that arrives while the reader is composing (the agent opened a
    // page) must not overwrite the word the IME is still building.
    if (composing.current) return
    setDraft(url)
    if (url) setShowLocal(false)
  }, [url])

  // Report the pane's rect: on resize, on scroll (the sidebar scrolls under it)
  // and when the tab changes. A closed pane reports a zero size, which parks the
  // native view off-screen without losing the page. The same zero parks it under
  // a modal dialog or a menu that overlaps the pane: the OS draws the view above
  // the app's DOM, so no z-index or backdrop could cover it the other way.
  useEffect(() => {
    if (!browser || framed) return
    // Scroll fires this many times a second; only a changed rect is worth an
    // IPC round trip.
    let last = ''
    let frame = 0
    let mutationFrame = 0
    const measure = () => {
      const box = viewRef.current?.getBoundingClientRect()
      // The grip belongs to the app, not to the page: a child webview placed
      // over it would swallow every drag below the address bar.
      const measured =
        !box || box.width < 2 + RAIL_GRIP || box.height < 2
          ? { x: 0, y: 0, w: 0, h: 0 }
          : {
              x: Math.round(box.left) + RAIL_GRIP,
              y: Math.round(box.top),
              w: Math.round(box.width) - RAIL_GRIP,
              h: Math.round(box.height),
            }
      // Parked, not closed: the page keeps its URL and state and returns to the
      // measured rect once the dialog or menu is gone.
      const rect = nativeSurfaceOccluded(measured) ? { x: 0, y: 0, w: 0, h: 0 } : measured
      return { rect, key: `${rect.x}:${rect.y}:${rect.w}:${rect.h}` }
    }
    const send = (rect: { x: number; y: number; w: number; h: number }, key: string) => {
      last = key
      browser.bounds(rect)
    }
    const report = () => {
      const { rect, key } = measure()
      if (key === last) return
      send(rect, key)
      // The native view is placed from the rect as it was when this frame's
      // layout started. When the pane and the window change together, that
      // rect is one layout behind and the page is left at the old place — the
      // drift this pane used to show on macOS. Re-measuring on the next frame
      // costs one `getBoundingClientRect` and corrects it.
      if (frame) cancelAnimationFrame(frame)
      frame = requestAnimationFrame(() => {
        frame = 0
        const next = measure()
        if (next.key !== last) send(next.rect, next.key)
      })
    }
    report()
    const observer = typeof ResizeObserver === 'function' ? new ResizeObserver(report) : null
    if (observer && viewRef.current) observer.observe(viewRef.current)
    window.addEventListener('resize', report)
    window.addEventListener('scroll', report, true)
    // A divider drag ends with a pointerup that no observer reports: the width
    // the reader let go at has to be the width the native view ends at.
    window.addEventListener('pointerup', report, true)
    window.addEventListener('mouseup', report, true)
    // Not every move has an event. A pane that shifts because a sibling
    // animates with `transform`, or because a late font changed the chrome's
    // height, never fires ResizeObserver — and the native view is not part of
    // the DOM, so nothing else would move it. One layout read every 300 ms is
    // cheaper than the IPC it avoids, and only a changed rect is reported.
    const sampler = window.setInterval(report, 300)
    // A dialog or menu opening over the pane moves nothing, so no observer
    // above sees it. Watch the DOM for the surfaces the occlusion check reads
    // and re-report on the next frame, coalesced, so the view parks and returns
    // promptly instead of waiting for the sampler.
    const onDomChange = () => {
      if (mutationFrame) return
      mutationFrame = requestAnimationFrame(() => {
        mutationFrame = 0
        report()
      })
    }
    const domObserver = typeof MutationObserver === 'function' ? new MutationObserver(onDomChange) : null
    if (domObserver && document.body) {
      domObserver.observe(document.body, {
        childList: true,
        subtree: true,
        attributes: true,
        attributeFilter: NATIVE_SURFACE_ATTRIBUTES,
      })
    }
    return () => {
      if (frame) cancelAnimationFrame(frame)
      if (mutationFrame) cancelAnimationFrame(mutationFrame)
      domObserver?.disconnect()
      window.clearInterval(sampler)
      observer?.disconnect()
      window.removeEventListener('resize', report)
      window.removeEventListener('scroll', report, true)
      window.removeEventListener('pointerup', report, true)
      window.removeEventListener('mouseup', report, true)
      browser.bounds({ x: 0, y: 0, w: 0, h: 0 })
    }
  }, [browser, framed])

  // A wheel goes to whichever window holds focus, not to the one under the
  // cursor. The app's composer usually holds it, so a wheel over the pane
  // reached the app, found nothing to scroll, and the page stood still. Hand
  // the gesture to the page instead. A page that already has focus swallows the
  // wheel itself, so this listener never sees it and nothing moves twice.
  useEffect(() => {
    if (framed || !browser) return
    const host = viewRef.current
    if (!host) return
    let pending = 0
    let frame = 0
    const flush = () => {
      frame = 0
      if (!pending) return
      const dy = pending
      pending = 0
      browser.scroll(dy)
    }
    const onWheel = (event: WheelEvent) => {
      // Pinch-zoom and horizontal pans belong to the page's own chrome.
      if (event.ctrlKey || !event.deltaY) return
      event.preventDefault()
      const step =
        event.deltaMode === 1 ? 16 : event.deltaMode === 2 ? Math.round(window.innerHeight * 0.9) : 1
      pending += event.deltaY * step
      if (!frame) frame = requestAnimationFrame(flush)
    }
    host.addEventListener('wheel', onWheel, { passive: false })
    return () => {
      host.removeEventListener('wheel', onWheel)
      if (frame) cancelAnimationFrame(frame)
    }
  }, [browser, framed])

  const openUrl = (raw: string) => {    const url = raw.trim()
    if (!url || !browser) return
    setShowLocal(false)
    browser.open(url)
  }

  const page = view?.browser.page
  const localReady = view?.browser.state === 'local' && page && showLocal
  // A host with no tab strip yet (or a test rendering one URL) still gets a
  // single read-only tab for the address on screen, so the strip never blinks
  // away just because the backend is older or a fixture omits it.
  const synthetic = !browserTabs || browserTabs.length === 0
  const tabs: BrowserTabInfo[] =
    !synthetic
      ? browserTabs!
      : url
        ? [{ id: '__current', url, title: '', active: true }]
        : []
  const isActive = (tab: BrowserTabInfo) => {
    if (synthetic) return true
    return browserActiveId !== undefined && browserActiveId !== null
      ? tab.id === browserActiveId
      : tab.active
  }
  const untitled = t('chat.rail.browser.untitled')

  return (
    <div className="chat-browser" data-testid="chat-rail-browser">
      <div className="chat-browser-tabs" data-testid="chat-browser-tabs" role="tablist">
        {tabs.map((tab) => {
          const label = tabLabel(tab, untitled)
          const active = isActive(tab)
          return (
            <div
              key={tab.id}
              className={`chat-browser-tab-wrap${active ? ' is-active' : ''}`}
            >
              <div
                role="tab"
                aria-selected={active}
                tabIndex={active ? 0 : -1}
                data-testid="chat-browser-tab"
                data-tab-id={tab.id}
                className={`chat-browser-tab${active ? ' is-active' : ''}`}
                title={tab.url || label}
                onClick={() => onTabSelect?.(tab.id)}
                onKeyDown={(event) => {
                  if (event.target !== event.currentTarget) return
                  if (event.key === 'Enter' || event.key === ' ') {
                    event.preventDefault()
                    onTabSelect?.(tab.id)
                  }
                }}
              >
                <span className="chat-browser-tab-title">{label}</span>
              </div>
              <button
                type="button"
                className="chat-browser-tab-close"
                data-testid="chat-browser-tab-close"
                aria-label={t('chat.rail.browser.closeTab', { title: label })}
                onClick={(event) => {
                  event.stopPropagation()
                  onTabClose?.(tab.id)
                }}
              >
                <Icon name="x" size={10} />
              </button>
            </div>
          )
        })}
        <button
          type="button"
          className="chat-browser-tab-new"
          data-testid="chat-browser-tab-new"
          aria-label={t('chat.rail.browser.newTab')}
          onClick={() => onTabNew?.()}
        >
          <Icon name="plus" size={12} />
        </button>
      </div>
      <form
        className="chat-browser-bar"
        onSubmit={(event) => {
          event.preventDefault()
          // Enter belongs to the IME while a word is open: it commits the
          // candidate. Navigating on it would open the raw pinyin as if it
          // were an address.
          if (composing.current) return
          openUrl(draft)
        }}
      >
        {/* A frame cannot be navigated by the host: the history and reload
            buttons would be dead, so the pane does not pretend to have them. */}
        {framed ? null : (
          <>
            {(['back', 'forward'] as const).map((step) => (
              <button
                key={step}
                type="button"
                className="chat-iconbtn"
                aria-label={t(step === 'back' ? 'chat.rail.browser.back' : 'chat.rail.browser.forward')}
                data-testid={`chat-browser-${step}`}
                onClick={() => browser?.action(step)}
              >
                <Icon name={step === 'back' ? 'arrowLeft' : 'chevron'} size={13} />
              </button>
            ))}
            <button
              type="button"
              className="chat-iconbtn"
              aria-label={t('chat.rail.browser.reload')}
              data-testid="chat-browser-reload"
              onClick={() => browser?.action('reload')}
            >
              <Icon name="refresh" size={13} />
            </button>
          </>
        )}
        <input
          className="chat-browser-input"
          data-testid="chat-browser-url"
          value={draft}
          placeholder={t('chat.rail.browser.placeholder')}
          aria-label={t('chat.rail.browser.placeholder')}
          onChange={(event) => setDraft(event.target.value)}
          onCompositionStart={() => {
            composing.current = true
          }}
          onCompositionEnd={(event) => {
            composing.current = false
            // Adopt what the IME committed, so a later `url` change compares
            // against the settled draft instead of the composition text.
            setDraft(event.currentTarget.value)
          }}
        />
      </form>

      <div className="chat-browser-view" ref={viewRef} data-testid="chat-browser-view">
        {localReady ? (
          <>
            <iframe
              className="chat-browser-frame"
              data-testid="chat-rail-browser-frame"
              title={page.relative}
              sandbox={page.sandbox}
              srcDoc={page.html}
            />
            <div className="chat-browser-actions">
              <span className="chat-browser-note">{t('chat.rail.browser.sandboxed')}</span>
              <span className="mono chat-browser-rendered">{size(page.bytes)}</span>
            </div>
          </>
        ) : null}
        {/* No native layer on this platform: the page itself goes in the pane.
            It is a real frame, so a site that refuses to be embedded (`X-Frame-
            Options`) stays blank — the note below says so and offers the
            system browser, which is the only way to reach those. */}
        {framed && url ? (
          <iframe
            className="chat-browser-frame"
            data-testid="chat-rail-browser-page"
            title={url}
            src={url}
          />
        ) : null}
        {url ? null : (
          <div className="chat-rail-empty" data-testid="chat-rail-browser-unavailable">
            <Icon name="globe" size={20} />
            <p>{t('chat.rail.browser.unavailable')}</p>
            {view?.browser.reason ? <small className="mono">{view.browser.reason}</small> : null}
          </div>
        )}
      </div>
      {framed ? (
        <div className="chat-browser-actions" data-testid="chat-browser-framed-note">
          <span className="chat-browser-note">{t('chat.rail.browser.framed')}</span>
          {url ? (
            <button
              type="button"
              className="chat-browser-open"
              data-testid="chat-browser-external"
              onClick={() => void invokeHost('open_external', { url }).catch(() => undefined)}
            >
              {t('chat.rail.browser.openExternal')}
            </button>
          ) : null}
        </div>
      ) : null}
    </div>
  )
}

function timeOf(at: string): string {
  const match = /T(\d{2}:\d{2})/.exec(at)
  return match ? match[1] : ''
}

function size(bytes: number): string {
  if (bytes >= 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`
  if (bytes >= 1024) return `${Math.round(bytes / 1024)} KB`
  return `${bytes} B`
}

function compact(value: number): string {
  return formatTokenAmount(value)
}

/**
 * The pane's left edge, as a handle.
 *
 * The rail holds reference material beside the conversation, and how much of
 * the window that deserves depends on what is in it: a spreadsheet wants width,
 * a list of files does not. Dragging reports the width to the page, which owns
 * the grid; the pane never guesses its own width from the DOM.
 */
function RailResizer({ width, onResize }: { width: number; onResize: (width: number) => void }) {
  const { t } = useI18n()
  const drag = useRef<{ pointer: number; startX: number; startWidth: number } | null>(null)
  const [dragging, setDragging] = useState(false)

  const emit = (width: number) => {
    // The pane may grow until the conversation beside it is down to a readable
    // minimum. Older builds stopped at 760px (and 70% of the window), which
    // felt like the drag was fighting the user on a wide monitor. Now the only
    // limit is leaving the conversation a column to speak in.
    const conversationMin = Math.max(MIN_CONVERSATION_WIDTH, Math.round(window.innerWidth * MIN_CONVERSATION_RATIO))
    const max = Math.max(MIN_RAIL_WIDTH, window.innerWidth - conversationMin)
    onResize(Math.min(max, Math.max(MIN_RAIL_WIDTH, Math.round(width))))
  }

  return (
    <div
      className={`chat-rail-resizer${dragging ? ' is-dragging' : ''}`}
      aria-valuenow={width}
      role="separator"
      aria-orientation="vertical"
      aria-label={t('chat.rail.resize')}
      data-testid="chat-rail-resizer"
      tabIndex={0}
      onPointerDown={(event) => {
        if (event.button !== 0) return
        drag.current = { pointer: event.pointerId, startX: event.clientX, startWidth: width }
        event.currentTarget.setPointerCapture(event.pointerId)
        document.body.classList.add('is-resizing-rail')
        setDragging(true)
      }}
      onPointerMove={(event) => {
        const state = drag.current
        if (!state || state.pointer !== event.pointerId) return
        // Dragging left makes the pane wider, so the delta is subtracted.
        emit(state.startWidth + (state.startX - event.clientX))
      }}
      onPointerUp={(event) => {
        if (drag.current?.pointer !== event.pointerId) return
        drag.current = null
        document.body.classList.remove('is-resizing-rail')
        setDragging(false)
        event.currentTarget.releasePointerCapture(event.pointerId)
      }}
      onKeyDown={(event) => {
        if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return
        event.preventDefault()
        emit(width + (event.key === 'ArrowLeft' ? KEY_STEP : -KEY_STEP))
      }}
    >
      <span aria-hidden="true" />
    </div>
  )
}

/** Narrowest a spreadsheet still reads in. */
const MIN_RAIL_WIDTH = 300
/** The conversation keeps at least this much room, so the pane cannot swallow it. */
const MIN_CONVERSATION_WIDTH = 360
/** ...and at least this share of the window on very wide monitors. */
const MIN_CONVERSATION_RATIO = 0.18
/** One arrow-key press. */
const KEY_STEP = 24
/**
 * The pane's left edge is the resize grip. A native page is placed exactly on
 * the rect it is given, so the rect starts this far in and the page cannot sit
 * on top of the one strip the reader needs to grab.
 */
const RAIL_GRIP = 8
