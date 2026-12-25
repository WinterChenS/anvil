// Tauri host bridge for the React app.
//
// R0-RS02 replaces the Go host's `/__anvil/*` HTTP endpoints with typed Tauri
// commands and a pushed system-theme event. The browser/jsdom paths keep the
// existing `fetch` fallbacks, so the 117 existing tests and the Vite dev server
// behave exactly as before.
//
// The module intentionally does not depend on `@tauri-apps/api`: the two calls
// it needs (`invoke`, `plugin:event|listen/unlisten`) are stable Tauri v2 IPC
// entry points, and avoiding a new npm package keeps `npm ci` deterministic for
// the acceptance runs.

export interface TauriInternals {
  invoke<T = unknown>(command: string, args?: Record<string, unknown>): Promise<T>
  transformCallback?: (callback: (payload: unknown) => void, once?: boolean) => number
}

/** Persisted preferences plus resolved theme, as returned by the host. */
export interface HostPreferences {
  theme: string
  systemDark: boolean
  resolved: string
  language: string
  /** Closing the window hides the app instead of ending the host. */
  closeToBackground: boolean
  /** Sends a system notification when a turn finishes (completed or failed). */
  notifyOnCompletion: boolean
}

/** Event the host emits when the Windows app theme flips. */
export const SYSTEM_THEME_EVENT = 'anvil://system-theme'

/** Event the host emits when the pane should come forward on a URL. */
export const BROWSER_SHOW_EVENT = 'anvil://browser-show'

/** Event the host emits whenever the browser tab strip changes. */
export const BROWSER_TABS_EVENT = 'anvil://browser-tabs'

/** One tab in the pane browser, as the host reports it. */
export interface BrowserTabInfo {
  id: string
  url: string
  title: string
  active: boolean
}

/** Snapshot of the pane browser's tabs, as returned by `browser_tabs`/events. */
export interface BrowserTabsState {
  tabs: BrowserTabInfo[]
  activeId: string | null
  open: boolean
  port: number
}

/**
 * Event the host emits when a turn starts that the page did not send.
 *
 * Two callers the page cannot observe on its own: a scheduled fire and a
 * background worker's report. The payload is only the session id — the page
 * still reads every token from the ledger; this event just tells an idle page
 * that there is something to read.
 */
export const RUN_STARTED_EVENT = 'anvil://run-started'

/** Event payload of {@link RUN_STARTED_EVENT}. */
export interface RunStartedPayload {
  sessionId?: string
  /** The run that just started; lets a new wake run be told apart from one
   * whose finishing flow is still cleaning up. */
  runId?: string
}

/** Event the host emits whenever the running background-worker list changes. */
export const WORKERS_EVENT = 'anvil://workers'

/** One in-flight background worker, as the host reports it. */
export interface WorkerInfo {
  id: string
  sessionId: string
  agent: string
  task: string
  model: string | null
  status: 'running' | 'completed' | 'failed' | 'interrupted' | string
  startedAt: string
  elapsedMs: number
}

/** Payload of {@link WORKERS_EVENT}. */
export interface WorkersPayload {
  workers?: WorkerInfo[]
}

/** One incremental npm output line while a runtime is being installed. */
export const RUNTIME_INSTALL_LOG_EVENT = 'anvil://runtime-install-log'

/** Payload of {@link RUNTIME_INSTALL_LOG_EVENT}. */
export interface RuntimeInstallLogPayload {
  runtimeId: string
  line: string
}

/** Event payload of {@link BROWSER_SHOW_EVENT}. */
export interface BrowserShowPayload {
  url: string
  tabId?: string
}

/** Event telling the page to start a new conversation from the tray menu. */
export const TRAY_NEW_SESSION_EVENT = 'anvil://tray-new-session'
/** Event telling the page to open settings from the tray menu. */
export const TRAY_OPEN_SETTINGS_EVENT = 'anvil://tray-open-settings'

/** Event payload of {@link SYSTEM_THEME_EVENT}. */
export interface SystemThemePayload {
  systemDark: boolean
  resolved: string
}

interface TauriWindow extends Window {
  __TAURI_INTERNALS__?: TauriInternals
}

function internals(): TauriInternals | null {
  if (typeof window === 'undefined') return null
  const candidate = (window as TauriWindow).__TAURI_INTERNALS__
  if (!candidate || typeof candidate.invoke !== 'function') return null
  return candidate
}

/** Whether the page runs inside the Tauri desktop host. */
export function isTauriHost(): boolean {
  return internals() !== null
}

/** Invokes a host command, rejecting when the host is unavailable. */
export function invokeHost<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  const host = internals()
  if (!host) return Promise.reject(new Error('Tauri host is not available'))
  return host.invoke<T>(command, args)
}

/**
 * Subscribes to a host event. Resolves with an unsubscribe function; the caller
 * must be able to unsubscribe synchronously, so the returned cleanup closes a
 * listener that may still be registering.
 */
export async function listenHost<T>(
  event: string,
  handler: (payload: T) => void,
): Promise<() => void> {
  const host = internals()
  if (!host || typeof host.transformCallback !== 'function') {
    throw new Error('Tauri host does not support events')
  }
  // Tauri delivers `{ event, id, payload }` to the registered callback.
  const callbackId = host.transformCallback((event) => {
    const payload = (event as { payload?: T } | null)?.payload
    handler(payload as T)
  })
  await host.invoke('plugin:event|listen', {
    event,
    target: { kind: 'Any' },
    handler: callbackId,
  })
  return () => {
    void host.invoke('plugin:event|unlisten', { event, eventId: callbackId }).catch(() => {})
  }
}

/** Reads the persisted theme/language and the current system theme. */
export function getHostPreferences(): Promise<HostPreferences> {
  return invokeHost<HostPreferences>('get_preferences')
}

/** Persists a theme and/or language patch. */
export function setHostPreferences(patch: {
  theme?: string
  language?: string
  closeToBackground?: boolean
  notifyOnCompletion?: boolean
}): Promise<HostPreferences> {
  return invokeHost<HostPreferences>('set_preferences', patch)
}

/** Sends one test system notification through the host's delivery path. */
export function notificationTest(): Promise<null> {
  return invokeHost<null>('notification_test')
}

/**
 * Writes one diagnostic line. Uses the typed `log_event` command under Tauri and
 * the historical `/__anvil/log` endpoint elsewhere, so `theme:`/`i18n:`/
 * `layout-probe:` signals keep reaching the host log in both modes.
 */
export function reportHostLog(message: string): void {
  if (isTauriHost()) {
    void invokeHost('log_event', { message }).catch(() => {})
    return
  }
  try {
    // `keepalive` keeps the line alive when the page is unloading (the layout
    // probe fires on unload too), matching the retired host's fetch call.
    void fetch('/__anvil/log', {
      method: 'POST',
      headers: { 'Content-Type': 'text/plain' },
      body: message,
      keepalive: true,
    }).catch(() => {})
  } catch {
    // Diagnostics must never break the UI.
  }
}
