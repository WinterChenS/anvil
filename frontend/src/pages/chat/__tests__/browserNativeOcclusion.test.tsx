// The chat rail and Super Bot right pane float a real child webview over the
// app. A modal dialog or a menu opened over that pane would sit underneath the
// page, because the OS draws the view above the DOM. `LiveBrowser` therefore
// parks the view at zero bounds while such a surface is up and restores the
// measured rect afterwards — the page keeps its state throughout.

import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { LanguageProvider } from '../../../i18n/LanguageProvider'
import type { LanguageEnvironment } from '../../../i18n/language'
import { LiveBrowser } from '../ChatRail'

vi.mock('../../../host/tauri', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../../../host/tauri')>()
  return { ...actual, invokeHost: vi.fn(async () => undefined) }
})

const environment: LanguageEnvironment = {
  initialLanguage: () => 'zh-CN',
  storage: { load: async () => undefined, save: async () => undefined },
  apply: () => undefined,
}

const ZERO = { x: 0, y: 0, w: 0, h: 0 }
/** The rect the native view gets for a pane box at 100,50 of 400×300 — the
 *  left grip belongs to the app, so the view starts 8px in. */
const PLACED = { x: 108, y: 50, w: 392, h: 300 }

function rect(left: number, top: number, width: number, height: number): DOMRect {
  return {
    left,
    top,
    width,
    height,
    right: left + width,
    bottom: top + height,
    x: left,
    y: top,
    toJSON: () => ({}),
  } as DOMRect
}

/** jsdom has no layout: give an element the box the test wants it to occupy. */
function place(element: Element, box: DOMRect): void {
  Object.defineProperty(element, 'getBoundingClientRect', { configurable: true, value: () => box })
}

function renderBrowser() {
  const bounds = vi.fn()
  render(
    <LanguageProvider environment={environment}>
      <LiveBrowser
        view={null}
        browser={{ open: vi.fn(), close: vi.fn(), action: vi.fn(), bounds, scroll: vi.fn() }}
        url="https://example.test/page"
      />
    </LanguageProvider>,
  )
  const pane = screen.getByTestId('chat-browser-view')
  // Give the pane a real box and let the pane report it, the way a laid-out
  // window would.
  place(pane, rect(100, 50, 400, 300))
  fireEvent(window, new Event('resize'))
  return { bounds, pane }
}

function addDialog(): HTMLElement {
  const dialog = document.createElement('div')
  dialog.setAttribute('role', 'dialog')
  dialog.setAttribute('aria-modal', 'true')
  document.body.appendChild(dialog)
  return dialog
}

function addSurface(role: string, box: DOMRect): HTMLElement {
  const surface = document.createElement('div')
  surface.setAttribute('role', role)
  place(surface, box)
  document.body.appendChild(surface)
  return surface
}

/** A couple of frames plus the observer microtask, for assertions of "no call". */
const settle = () => new Promise((resolve) => setTimeout(resolve, 60))

beforeEach(() => {
  delete document.documentElement.dataset.browserPane
})

afterEach(() => {
  cleanup()
  document.body.innerHTML = ''
})

describe('LiveBrowser under native-surface overlays', () => {
  it('parks the view under a modal dialog and restores it when the dialog closes', async () => {
    const { bounds } = renderBrowser()
    await waitFor(() => expect(bounds).toHaveBeenLastCalledWith(PLACED))

    // The Super Bot credential modal / attachment preview, opened over the
    // kept handoff pane: the native view must get out of its way.
    const dialog = addDialog()
    await waitFor(() => expect(bounds).toHaveBeenLastCalledWith(ZERO))

    // Only the bounds moved: the pane and its page stay mounted.
    expect(screen.getByTestId('chat-browser-url')).toHaveValue('https://example.test/page')
    expect(screen.getByTestId('chat-browser-view')).toBeInTheDocument()

    dialog.remove()
    await waitFor(() => expect(bounds).toHaveBeenLastCalledWith(PLACED))
  })

  it('ignores unrelated DOM changes once the view is placed', async () => {
    const { bounds } = renderBrowser()
    await waitFor(() => expect(bounds).toHaveBeenLastCalledWith(PLACED))
    const calls = bounds.mock.calls.length

    // Streaming rows and other DOM churn re-report the same rect; the dedup key
    // keeps that from becoming an IPC round trip.
    const row = document.createElement('span')
    row.textContent = 'streamed text'
    document.body.appendChild(row)
    await settle()
    expect(bounds).toHaveBeenCalledTimes(calls)

    row.remove()
    await settle()
    expect(bounds).toHaveBeenCalledTimes(calls)
  })

  it('parks only for a menu that overlaps the pane, not one that misses it', async () => {
    const { bounds } = renderBrowser()
    await waitFor(() => expect(bounds).toHaveBeenLastCalledWith(PLACED))

    // A context menu on the left half of the window: the pane stays visible.
    const away = addSurface('menu', rect(10, 60, 60, 60))
    await settle()
    expect(bounds).toHaveBeenLastCalledWith(PLACED)

    // The same menu over the pane would be swallowed, so the view parks.
    away.remove()
    const over = addSurface('menu', rect(300, 100, 180, 160))
    await waitFor(() => expect(bounds).toHaveBeenLastCalledWith(ZERO))

    over.remove()
    await waitFor(() => expect(bounds).toHaveBeenLastCalledWith(PLACED))
  })

  it('parks under a dialog whose aria-modal is set after mount', async () => {
    const { bounds } = renderBrowser()
    await waitFor(() => expect(bounds).toHaveBeenLastCalledWith(PLACED))

    const dialog = document.createElement('div')
    dialog.setAttribute('role', 'dialog')
    document.body.appendChild(dialog)
    await settle()
    expect(bounds).toHaveBeenLastCalledWith(PLACED)

    dialog.setAttribute('aria-modal', 'true')
    await waitFor(() => expect(bounds).toHaveBeenLastCalledWith(ZERO))

    dialog.removeAttribute('aria-modal')
    await waitFor(() => expect(bounds).toHaveBeenLastCalledWith(PLACED))
  })

  it('never reports bounds for a framed page, dialog or not', async () => {
    document.documentElement.dataset.browserPane = 'iframe'
    const bounds = vi.fn()
    render(
      <LanguageProvider environment={environment}>
        <LiveBrowser
          view={null}
          browser={{ open: vi.fn(), close: vi.fn(), action: vi.fn(), bounds, scroll: vi.fn() }}
          url="https://example.test/page"
        />
      </LanguageProvider>,
    )
    addDialog()
    await settle()
    expect(bounds).not.toHaveBeenCalled()
  })

  it('parks the view on unmount and stops watching the DOM', async () => {
    const { bounds } = renderBrowser()
    await waitFor(() => expect(bounds).toHaveBeenLastCalledWith(PLACED))

    cleanup()
    expect(bounds).toHaveBeenLastCalledWith(ZERO)
    const calls = bounds.mock.calls.length

    // A menu opening after the pane is gone must not drive a dead view.
    addSurface('menu', rect(300, 100, 180, 160))
    await settle()
    expect(bounds).toHaveBeenCalledTimes(calls)
  })
})
