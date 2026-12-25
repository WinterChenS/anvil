/**
 * The app-wide text context menu lives above pages, so failures on its copy /
 * paste commands are announced through a document event. ChatPage listens to
 * keep its existing `chat-notice` status in sync; pages without a notice area
 * simply ignore it.
 */
export const TEXT_CONTEXT_MENU_NOTICE_EVENT = 'anvil:text-context-menu-notice'

export function notifyTextContextMenu(message: string): void {
  if (typeof document === 'undefined') return
  document.dispatchEvent(new CustomEvent(TEXT_CONTEXT_MENU_NOTICE_EVENT, { detail: message }))
}
