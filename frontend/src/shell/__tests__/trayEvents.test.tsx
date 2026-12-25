import { cleanup, render, screen, waitFor } from '@testing-library/react'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, describe, expect, it } from 'vitest'
import { AppRoutes } from '../../App'
import {
  TRAY_NEW_SESSION_EVENT,
  TRAY_OPEN_SETTINGS_EVENT,
  type TauriInternals,
} from '../../host/tauri'

function installHost() {
  const handlers = new Map<number, (event: unknown) => void>()
  const listeners = new Map<string, Set<number>>()
  let nextId = 0
  const internals = {
    invoke: async (command: string, args?: Record<string, unknown>) => {
      if (command === 'plugin:event|listen') {
        const event = String(args?.event ?? '')
        const id = Number(args?.handler ?? 0)
        const set = listeners.get(event) ?? new Set<number>()
        set.add(id)
        listeners.set(event, set)
        return id
      }
      if (command === 'plugin:event|unlisten') {
        listeners.get(String(args?.event ?? ''))?.delete(Number(args?.eventId ?? 0))
        return null
      }
      if (command === 'catalog_snapshot' || command === 'catalog_refresh') {
        return {
          agents: [],
          runtimes: [],
          models: [],
          skills: [],
          tools: [],
          mcp: [],
          syncs: [],
          adapterFailures: [],
          scannedAt: '2026-12-23T00:00:00Z',
        }
      }
      if (command === 'session_list') return { sessions: [], total: 0 }
      if (command === 'session_projects') return []
      if (command === 'session_events') return []
      if (command === 'session_latest_seq') return 0
      if (command === 'workspace_defaults') {
        return { defaultWorkspace: '/tmp/anvil-workspace', projectsRoot: '/tmp/anvil-projects' }
      }
      if (command === 'workspace_ensure') return '/tmp/anvil-workspace'
      if (command === 'pi_subagent_status') {
        return { installed: true, canInstall: false, extensionDir: '', source: '', agents: 0, prompts: 0 }
      }
      if (command === 'get_preferences') {
        return {
          theme: 'system',
          systemDark: false,
          resolved: 'light',
          language: 'zh-CN',
          closeToBackground: true,
          notifyOnCompletion: true,
        }
      }
      return null
    },
    transformCallback: (callback: (event: unknown) => void) => {
      const id = ++nextId
      handlers.set(id, callback)
      return id
    },
  }
  ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ =
    internals as unknown as TauriInternals
  return {
    listening: (event: string) => (listeners.get(event)?.size ?? 0) > 0,
    emit: (event: string, payload: unknown) => {
      for (const id of listeners.get(event) ?? []) {
        handlers.get(id)?.({ event, id, payload })
      }
    },
  }
}

afterEach(() => {
  cleanup()
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
  window.localStorage.clear()
})

describe('tray menu events', () => {
  it('starts a new conversation from the tray and opens settings from the tray', async () => {
    const host = installHost()
    render(
      <MemoryRouter initialEntries={['/settings']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    await waitFor(() => expect(screen.getByTestId('settings-page')).toBeInTheDocument())
    await waitFor(() => expect(host.listening(TRAY_NEW_SESSION_EVENT)).toBe(true))
    await waitFor(() => expect(host.listening(TRAY_OPEN_SETTINGS_EVENT)).toBe(true))

    host.emit(TRAY_NEW_SESSION_EVENT, {})
    await waitFor(() => expect(screen.getByTestId('chat-page')).toBeInTheDocument())
    expect(window.localStorage.getItem('anvil.chat.session')).toBeNull()

    host.emit(TRAY_OPEN_SETTINGS_EVENT, {})
    await waitFor(() => expect(screen.getByTestId('settings-page')).toBeInTheDocument())
  })
})
