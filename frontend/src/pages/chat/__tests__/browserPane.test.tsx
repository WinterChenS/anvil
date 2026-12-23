// The chat pane has two ways to show a page, and only one of them involves the
// host: a native child webview on Windows/macOS, a frame on Linux (where Tauri
// cannot place a second webview at all — see `browserPane.ts`).
//
// These tests pin the frame path, because that one is the easy thing to break
// silently: an iframe that is never rendered, or a `bounds` report that still
// fires and ends up moving a native view that does not exist.

import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { BrowserTabInfo, RailView } from '../../../chat/client'
import { LanguageProvider } from '../../../i18n/LanguageProvider'
import type { LanguageEnvironment } from '../../../i18n/language'
import ChatRail, { type RailLive } from '../ChatRail'
import { previewOpensInBrowser } from '../browserPane'

const invokeHost = vi.fn(async (_command: string, _args?: unknown) => undefined)

vi.mock('../../../host/tauri', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../../../host/tauri')>()
  return { ...actual, invokeHost: (command: string, args?: unknown) => invokeHost(command, args) }
})

const environment: LanguageEnvironment = {
  initialLanguage: () => 'zh-CN',
  storage: { load: async () => undefined, save: async () => undefined },
  apply: () => undefined,
}

function emptyView(): RailView {
  return {
    turns: [],
    exec: [],
    artifacts: [],
    sources: [],
    references: [],
    subagents: [],
    browser: { state: 'unavailable', reason: '' },
    outsidePaths: 0,
    empty: false,
  }
}

function renderPane(url: string, bounds = vi.fn()) {
  const live: RailLive = {
    view: emptyView(),
    running: false,
    browserUrl: url,
    browser: { open: vi.fn(), close: vi.fn(), action: vi.fn(), bounds, scroll: vi.fn() },
    onTurn: () => undefined,
  }
  render(
    <LanguageProvider environment={environment}>
      <ChatRail
        sample={false}
        live={live}
        open
        tab="browser"
        onTab={() => undefined}
        onClose={() => undefined}
        onNotice={() => undefined}
        onResize={() => undefined}
        width={420}
      />
    </LanguageProvider>,
  )
  return bounds
}

beforeEach(() => {
  invokeHost.mockClear()
  delete document.documentElement.dataset.browserPane
})

afterEach(cleanup)

describe('chat pane browser', () => {
  it('uses the native view when the host can place one', () => {
    const bounds = renderPane('https://example.com/report')
    // No frame on this path: the native layer is drawn over the pane.
    expect(screen.queryByTestId('chat-rail-browser-page')).toBeNull()
    expect(screen.queryByTestId('chat-browser-framed-note')).toBeNull()
    expect(screen.getByTestId('chat-browser-reload')).toBeInTheDocument()
    // The pane reports where it is, timestamp and size included.
    expect(bounds).toHaveBeenCalled()
  })

  it('hands a wheel the app received to the page, once, on the next frame', async () => {
    const scroll = vi.fn()
    const bounds = vi.fn()
    const live = {
      view: emptyView(),
      running: false,
      browserUrl: 'https://example.com/report',
      browser: { open: vi.fn(), close: vi.fn(), action: vi.fn(), bounds, scroll },
      onTurn: () => undefined,
    } as unknown as RailLive
    render(
      <LanguageProvider environment={environment}>
        <ChatRail
          sample={false}
          live={live}
          open
          tab="browser"
          onTab={() => undefined}
          onClose={() => undefined}
          onNotice={() => undefined}
          onResize={() => undefined}
          width={420}
        />
      </LanguageProvider>,
    )

    const pane = screen.getByTestId('chat-browser-view')
    // Two notches before the next frame are one scroll: a wheel that lands on
    // the app must not become a burst of IPC round trips.
    pane.dispatchEvent(new WheelEvent('wheel', { deltaY: 120, bubbles: true, cancelable: true }))
    pane.dispatchEvent(new WheelEvent('wheel', { deltaY: 60, bubbles: true, cancelable: true }))
    await waitFor(() => expect(scroll).toHaveBeenCalledTimes(1))
    expect(scroll).toHaveBeenCalledWith(180)
  })

  it('embeds the page in a frame when the host cannot place a view', async () => {
    document.documentElement.dataset.browserPane = 'iframe'
    const bounds = renderPane('https://example.com/report')

    const frame = screen.getByTestId('chat-rail-browser-page')
    expect(frame.tagName).toBe('IFRAME')
    expect(frame).toHaveAttribute('src', 'https://example.com/report')
    // A frame cannot be driven by the host, so its controls are not offered and
    // no placement is reported (there is nothing to place).
    expect(screen.queryByTestId('chat-browser-reload')).toBeNull()
    expect(screen.queryByTestId('chat-browser-back')).toBeNull()
    expect(bounds).not.toHaveBeenCalled()
    expect(screen.getByTestId('chat-browser-framed-note')).toHaveTextContent('内嵌框架')

    // The one way out of a page that refuses to be embedded.
    await userEvent.click(screen.getByTestId('chat-browser-external'))
    expect(invokeHost).toHaveBeenCalledWith('open_external', { url: 'https://example.com/report' })
  })

  it('states why a framed page can stay blank instead of showing nothing', () => {
    document.documentElement.dataset.browserPane = 'iframe'
    renderPane('')
    // No address yet: the pane keeps its empty state, and the frame note still
    // explains the platform instead of leaving a silent gap.
    expect(screen.getByTestId('chat-rail-browser-unavailable')).toBeInTheDocument()
    expect(screen.getByTestId('chat-browser-framed-note')).toBeInTheDocument()
    expect(screen.queryByTestId('chat-rail-browser-page')).toBeNull()
  })
})

describe('the address bar and the IME', () => {
  /** The pane, with the address the host reports and a way to replace it. */
  function renderRail(initialUrl: string) {
    const open = vi.fn()
    const make = (browserUrl: string): RailLive => ({
      view: emptyView(),
      running: false,
      browserUrl,
      browser: { open, close: vi.fn(), action: vi.fn(), bounds: vi.fn(), scroll: vi.fn() },
      onTurn: () => undefined,
    })
    const tree = (browserUrl: string) => (
      <LanguageProvider environment={environment}>
        <ChatRail
          sample={false}
          live={make(browserUrl)}
          open
          tab="browser"
          onTab={() => undefined}
          onClose={() => undefined}
          onNotice={() => undefined}
          onResize={() => undefined}
          width={420}
        />
      </LanguageProvider>
    )
    const view = render(tree(initialUrl))
    return { open, rerenderUrl: (next: string) => view.rerender(tree(next)) }
  }

  it('does not overwrite a word the IME is still building', () => {
    const { rerenderUrl } = renderRail('https://one.example')
    const input = screen.getByTestId('chat-browser-url') as HTMLInputElement

    fireEvent.compositionStart(input)
    fireEvent.change(input, { target: { value: 'woshi' } })
    // The agent opens a page while the reader is mid-word. Writing the field
    // back here is what turns a composition into stray characters.
    rerenderUrl('https://two.example')
    expect(input.value).toBe('woshi')

    // Settled: a later address is adopted again.
    fireEvent.compositionEnd(input, { target: { value: 'woshi' } })
    expect(input.value).toBe('woshi')
    rerenderUrl('https://three.example')
    expect(input.value).toBe('https://three.example')
  })

  it('does not navigate on the Enter that commits a candidate', () => {
    const { open } = renderRail('https://one.example')
    const input = screen.getByTestId('chat-browser-url') as HTMLInputElement
    const form = input.closest('form')
    expect(form).not.toBeNull()

    fireEvent.compositionStart(input)
    fireEvent.change(input, { target: { value: 'woshi' } })
    fireEvent.submit(form!)
    // Enter belonged to the IME: opening `https://woshi` would be wrong.
    expect(open).not.toHaveBeenCalled()

    fireEvent.compositionEnd(input, { target: { value: 'woshi' } })
    fireEvent.submit(form!)
    expect(open).toHaveBeenCalledWith('woshi')
  })
})

describe('browser tabs strip', () => {
  function renderLive(live: Partial<RailLive>) {
    const full: RailLive = {
      view: emptyView(),
      running: false,
      browserUrl: 'https://example.com/report',
      browser: { open: vi.fn(), close: vi.fn(), action: vi.fn(), bounds: vi.fn(), scroll: vi.fn() },
      onTurn: () => undefined,
      ...live,
    }
    render(
      <LanguageProvider environment={environment}>
        <ChatRail
          sample={false}
          live={full}
          open
          tab="browser"
          onTab={() => undefined}
          onClose={() => undefined}
          onNotice={() => undefined}
          onResize={() => undefined}
          width={420}
        />
      </LanguageProvider>,
    )
  }

  it('renders each host tab and reports select, close and new', () => {
    const onSelect = vi.fn()
    const onClose = vi.fn()
    const onNew = vi.fn()
    const tabs: BrowserTabInfo[] = [
      { id: 't1', url: 'https://one.example/a', title: 'One', active: false },
      { id: 't2', url: 'https://two.example/b', title: '', active: true },
    ]
    renderLive({
      browserTabs: tabs,
      browserActiveId: 't2',
      onBrowserTabSelect: onSelect,
      onBrowserTabClose: onClose,
      onBrowserTabNew: onNew,
    })

    const strip = screen.getByTestId('chat-browser-tabs')
    expect(strip).toBeInTheDocument()
    const rows = within(strip).getAllByTestId('chat-browser-tab')
    expect(rows).toHaveLength(2)
    expect(rows[0]).toHaveAttribute('data-tab-id', 't1')
    expect(rows[0]).toHaveAttribute('aria-selected', 'false')
    expect(rows[0]).toHaveTextContent('One')
    expect(rows[1]).toHaveAttribute('data-tab-id', 't2')
    expect(rows[1]).toHaveAttribute('aria-selected', 'true')
    // An empty title falls back to the URL's hostname.
    expect(rows[1]).toHaveTextContent('two.example')

    fireEvent.click(rows[0])
    expect(onSelect).toHaveBeenCalledWith('t1')
    fireEvent.keyDown(rows[0], { key: 'Enter' })
    fireEvent.keyDown(rows[0], { key: ' ' })
    expect(onSelect).toHaveBeenCalledTimes(3)
    expect(onSelect).toHaveBeenLastCalledWith('t1')

    const closeButtons = within(strip).getAllByTestId('chat-browser-tab-close')
    expect(closeButtons[0]).toHaveAttribute('aria-label', '关闭标签页 One')
    fireEvent.click(closeButtons[0])
    expect(onClose).toHaveBeenCalledWith('t1')
    // The close button must not also select the tab under it.
    expect(onSelect).toHaveBeenCalledTimes(3)

    fireEvent.click(screen.getByTestId('chat-browser-tab-new'))
    expect(onNew).toHaveBeenCalledTimes(1)
  })

  it('falls back to untitled when a tab has neither title nor usable URL', () => {
    renderLive({
      browserTabs: [{ id: 't1', url: 'about:blank', title: '', active: true }],
      browserActiveId: 't1',
    })
    const tab = screen.getByTestId('chat-browser-tab')
    expect(tab).toHaveTextContent('未命名页面')
    expect(screen.getByTestId('chat-browser-tab-close')).toHaveAttribute(
      'aria-label',
      '关闭标签页 未命名页面',
    )
  })

  it('synthesizes one active tab for a lone URL and still shows the strip when empty', () => {
    renderLive({ browserUrl: 'https://solo.example/page' })
    const synthetic = screen.getByTestId('chat-browser-tab')
    expect(synthetic).toHaveAttribute('data-tab-id', '__current')
    expect(synthetic).toHaveAttribute('aria-selected', 'true')
    expect(synthetic).toHaveTextContent('solo.example')
    expect(screen.getByTestId('chat-browser-tab-new')).toBeInTheDocument()

    cleanup()
    renderLive({ browserUrl: '', browserTabs: [] })
    expect(screen.getByTestId('chat-browser-tabs')).toBeInTheDocument()
    expect(screen.queryByTestId('chat-browser-tab')).toBeNull()
    expect(screen.getByTestId('chat-browser-tab-new')).toBeInTheDocument()
  })
})

describe('where a written file is previewed', () => {
  it('sends an HTML artifact to the pane browser, everything else to the preview', () => {
    // An HTML artifact is a page: its own scripts and relative assets need the
    // pane's real webview. Markdown, tables, images and PDFs are content to
    // read and stay in the preview pane, which renders without executing.
    expect(previewOpensInBrowser('D:/project/out/report.html')).toBe(true)
    expect(previewOpensInBrowser('D:/project/out/Report.HTM')).toBe(true)
    expect(previewOpensInBrowser('out/page.html')).toBe(true)
    expect(previewOpensInBrowser('D:/project/out/report.md')).toBe(false)
    expect(previewOpensInBrowser('D:/project/out/report.html.bak')).toBe(false)
    expect(previewOpensInBrowser('D:/project/out/report')).toBe(false)
    // A platform that cannot float a native view has no browser to hand the
    // file to, so the preview pane keeps it.
    expect(previewOpensInBrowser('D:/project/out/report.html', 'iframe')).toBe(false)
  })
})
