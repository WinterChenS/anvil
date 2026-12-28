// The native browser pane is a child webview the OS draws over the app's DOM:
// it ignores z-index and every backdrop, so a dialog or a menu opened above
// the pane ends up underneath the page. The pane's only way out of the way is
// its zero bounds (see `LiveBrowser` in `ChatRail.tsx`): the host parks the
// view without touching the page, and the view returns to its measured rect
// once nothing needs to sit above it.
//
// This module answers one question for that code: does a DOM surface the
// reader needs sit above the native view right now?

/** A rectangle in window coordinates; the same shape the host is given. */
export type NativeViewRect = { x: number; y: number; w: number; h: number }

/**
 * Dialogs whose backdrop covers the whole window, so the native view must be
 * parked wherever it is — geometry does not matter, the modal owns the screen.
 * `alertdialog` is a modal dialog role too (the app's confirm dialogs use it).
 */
const MODAL_DIALOGS = '[role="dialog"][aria-modal="true"], [role="alertdialog"][aria-modal="true"], dialog[open]'

/**
 * Surfaces that float over the app without taking the window: menus, listboxes
 * and any portal explicitly marked as covering the native view. These only
 * matter where they overlap the view — a menu on the other side of the window
 * leaves the page visible.
 */
const FLOATING_SURFACES = '[role="menu"], [role="listbox"], [data-native-surface-occluder]'

/** Whether two rectangles share any area; edges that only touch cover nothing. */
function overlaps(pane: NativeViewRect, box: DOMRect): boolean {
  if (pane.w <= 0 || pane.h <= 0 || box.width <= 0 || box.height <= 0) return false
  return (
    pane.x < box.right && box.left < pane.x + pane.w && pane.y < box.bottom && box.top < pane.y + pane.h
  )
}

/**
 * Whether the native browser view must be parked so DOM UI stays visible and
 * clickable.
 *
 * @param pane The native view's rect; a missing or zero-area rect means no view
 *             is on screen, so only a modal dialog still forces occlusion.
 * @param root The DOM searched for occluding surfaces; the whole document
 *             unless a test scopes it.
 */
export function nativeSurfaceOccluded(
  pane: NativeViewRect | null | undefined,
  root: ParentNode | undefined = typeof document === 'undefined' ? undefined : document,
): boolean {
  if (!root) return false
  // A modal dialog is above everything, including the native view, whatever
  // its own size or position.
  if (root.querySelector(MODAL_DIALOGS)) return true
  if (!pane || pane.w <= 0 || pane.h <= 0) return false
  for (const surface of root.querySelectorAll(FLOATING_SURFACES)) {
    if (overlaps(pane, surface.getBoundingClientRect())) return true
  }
  return false
}

/** Node types the occlusion check reads; `LiveBrowser` observes only these. */
export const NATIVE_SURFACE_ATTRIBUTES = ['role', 'aria-modal', 'open', 'data-native-surface-occluder']
