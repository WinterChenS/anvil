// Clipboard text reads for the chat composer's right-click menu.
//
// A WKWebView treats `navigator.clipboard.readText()` in a context menu as a
// request it cannot grant silently: macOS puts a system "Paste" authorization
// bubble over the page even after the native context menu is suppressed. In the
// Tauri desktop host the text is read through the host's own OS clipboard
// instead, and the browser path never runs there. The browser/jsdom fallback
// stays for the Vite dev server and the existing tests.

import { invokeHost, isTauriHost } from './tauri'

export type ClipboardReadResult =
  | { ok: true; text: string }
  | { ok: false; host: boolean }

/** Reads the current clipboard text, using the native host under Tauri. */
export async function readClipboardText(): Promise<ClipboardReadResult> {
  if (isTauriHost()) {
    try {
      const value = await invokeHost<string | null>('read_clipboard_text')
      return { ok: true, text: typeof value === 'string' ? value : '' }
    } catch {
      return { ok: false, host: true }
    }
  }
  try {
    if (!navigator.clipboard?.readText) return { ok: false, host: false }
    const text = await navigator.clipboard.readText()
    return { ok: true, text: typeof text === 'string' ? text : '' }
  } catch {
    return { ok: false, host: false }
  }
}
