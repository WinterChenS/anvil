// The native browser pane is drawn by the OS over the app's DOM, so a dialog
// or a menu over the pane would sit under the page. These tests pin when the
// occlusion check asks `LiveBrowser` to park the view: any modal dialog,
// anywhere, and any floating surface that overlaps the pane — nothing else.

import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { nativeSurfaceOccluded, type NativeViewRect } from '../nativeSurface'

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
function place(element: Element, box: DOMRect): Element {
  Object.defineProperty(element, 'getBoundingClientRect', { configurable: true, value: () => box })
  return element
}

function append(html: string): HTMLElement {
  const host = document.createElement('div')
  host.innerHTML = html
  document.body.appendChild(host)
  return host.firstElementChild as HTMLElement
}

/** The pane the native view covers: right half of the window. */
const PANE: NativeViewRect = { x: 600, y: 100, w: 400, h: 600 }

beforeEach(() => {
  document.body.innerHTML = ''
})

afterEach(() => {
  document.body.innerHTML = ''
})

describe('nativeSurfaceOccluded — modal dialogs', () => {
  it('parks the view for a modal dialog anywhere, whatever its geometry', () => {
    const dialog = append('<div role="dialog" aria-modal="true"></div>')
    // Far left of the pane, zero-sized in jsdom — geometry does not matter:
    // the modal's backdrop is meant to cover the whole window.
    place(dialog, rect(10, 10, 20, 20))
    expect(nativeSurfaceOccluded(PANE)).toBe(true)

    dialog.remove()
    expect(nativeSurfaceOccluded(PANE)).toBe(false)
  })

  it('parks the view for an alertdialog and a native dialog[open]', () => {
    const alert = append('<div role="alertdialog" aria-modal="true"></div>')
    expect(nativeSurfaceOccluded(PANE)).toBe(true)
    alert.remove()

    const dialog = append('<dialog open></dialog>')
    expect(nativeSurfaceOccluded(PANE)).toBe(true)
    dialog.removeAttribute('open')
    // A closed dialog is not on screen.
    expect(nativeSurfaceOccluded(PANE)).toBe(false)
  })

  it('ignores a dialog that is not modal', () => {
    append('<div role="dialog"></div>')
    expect(nativeSurfaceOccluded(PANE)).toBe(false)
  })

  it('forces occlusion for a modal even when there is no pane rect', () => {
    append('<div role="dialog" aria-modal="true"></div>')
    expect(nativeSurfaceOccluded(null)).toBe(true)
    expect(nativeSurfaceOccluded({ x: 0, y: 0, w: 0, h: 0 })).toBe(true)
  })

  it('searches the given root instead of the whole document', () => {
    append('<div role="dialog" aria-modal="true"></div>')
    const scope = document.createElement('div')
    document.body.appendChild(scope)
    expect(nativeSurfaceOccluded(PANE, scope)).toBe(false)
    expect(nativeSurfaceOccluded(PANE)).toBe(true)
  })
})

describe('nativeSurfaceOccluded — floating surfaces', () => {
  it('parks the view only when a menu overlaps the pane', () => {
    // A menu hanging over the bottom-right of the pane.
    const menu = append('<div role="menu"></div>')
    place(menu, rect(700, 300, 200, 160))
    expect(nativeSurfaceOccluded(PANE)).toBe(true)

    // The same menu on the far left of the window leaves the pane visible.
    place(menu, rect(40, 300, 200, 160))
    expect(nativeSurfaceOccluded(PANE)).toBe(false)
    menu.remove()
  })

  it('treats a menu that only touches the pane edge as not covering it', () => {
    const menu = append('<div role="menu"></div>')
    // right edge == pane left edge: adjacent, no shared area.
    place(menu, rect(400, 100, 200, 160))
    expect(nativeSurfaceOccluded(PANE)).toBe(false)
    place(menu, rect(600, 100, 100, 160))
    expect(nativeSurfaceOccluded(PANE)).toBe(true)
  })

  it('does not park for a menu with no box, e.g. display:none', () => {
    append('<div role="menu"></div>')
    expect(nativeSurfaceOccluded(PANE)).toBe(false)
  })

  it('treats listboxes and marked portals the same way as menus', () => {
    const listbox = append('<div role="listbox"></div>')
    place(listbox, rect(650, 200, 120, 200))
    expect(nativeSurfaceOccluded(PANE)).toBe(true)
    listbox.remove()

    const marked = append('<div data-native-surface-occluder="true"></div>')
    place(marked, rect(650, 200, 120, 200))
    expect(nativeSurfaceOccluded(PANE)).toBe(true)
    marked.remove()

    const outside = append('<div data-native-surface-occluder="true"></div>')
    place(outside, rect(10, 200, 120, 200))
    expect(nativeSurfaceOccluded(PANE)).toBe(false)
  })

  it('finds one overlapping surface among several that do not', () => {
    const away = append('<div role="menu"></div>')
    place(away, rect(10, 10, 100, 100))
    const alsoAway = append('<div role="listbox"></div>')
    place(alsoAway, rect(10, 200, 100, 100))
    expect(nativeSurfaceOccluded(PANE)).toBe(false)

    const over = append('<div role="listbox"></div>')
    place(over, rect(600, 650, 100, 100))
    expect(nativeSurfaceOccluded(PANE)).toBe(true)
  })

  it('does not park a floating surface when there is no pane rect', () => {
    const menu = append('<div role="menu"></div>')
    place(menu, rect(700, 300, 200, 160))
    expect(nativeSurfaceOccluded(null)).toBe(false)
    expect(nativeSurfaceOccluded(undefined)).toBe(false)
    expect(nativeSurfaceOccluded({ x: 0, y: 0, w: 0, h: 0 })).toBe(false)
  })
})
