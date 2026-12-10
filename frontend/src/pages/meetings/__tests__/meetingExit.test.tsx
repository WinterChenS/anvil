import { cleanup, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { AppRoutes } from '../../../App'
import * as hostModule from '../../../host/tauri'
import type { TauriInternals } from '../../../host/tauri'
import { LanguageProvider } from '../../../i18n/LanguageProvider'
import { MEETING_EXIT_EVENT } from '../../../meetings/client'
import MeetingExitDialog from '../MeetingExitDialog'

interface Call {
  command: string
  args: Record<string, unknown> | undefined
}

type Answer = unknown | ((args: Record<string, unknown> | undefined) => unknown)

interface FakeHost {
  calls: Call[]
  /** Whether something is currently subscribed to `event`. */
  listening(event: string): boolean
  /** Delivers a host event to every listener registered for it. */
  emit(event: string, payload: unknown): void
}

/**
 * A host that carries events the way Tauri does: `transformCallback` hands back
 * an id, `plugin:event|listen` registers the id, and an event reaches the page
 * as `{ event, id, payload }` through that callback.
 */
function installHost(answers: Record<string, Answer> = {}): FakeHost {
  const calls: Call[] = []
  const callbacks = new Map<number, (value: unknown) => void>()
  const listens: { event: string; handler: number }[] = []
  let nextId = 1

  const internals = {
    transformCallback: (callback: (value: unknown) => void) => {
      const id = nextId++
      callbacks.set(id, callback)
      return id
    },
    invoke: async (command: string, args?: Record<string, unknown>) => {
      calls.push({ command, args })
      if (command === 'plugin:event|listen') {
        const handler = Number(args?.handler)
        listens.push({ event: String(args?.event), handler })
        return handler
      }
      if (command === 'plugin:event|unlisten') {
        const handler = Number(args?.eventId)
        const at = listens.findIndex((entry) => entry.handler === handler)
        if (at >= 0) listens.splice(at, 1)
        return null
      }
      const answer = command in answers ? answers[command] : undefined
      return typeof answer === 'function'
        ? (answer as (value: Record<string, unknown> | undefined) => unknown)(args)
        : answer
    },
  }
  ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ =
    internals as unknown as TauriInternals

  return {
    calls,
    listening: (event) => listens.some((entry) => entry.event === event),
    emit: (event, payload) => {
      for (const entry of listens.filter((item) => item.event === event)) {
        callbacks.get(entry.handler)?.({ event, id: entry.handler, payload })
      }
    },
  }
}

/** The close question the host sends while a recording runs. */
async function requestExit(host: FakeHost) {
  await waitFor(() => expect(host.listening(MEETING_EXIT_EVENT)).toBe(true))
  host.emit(MEETING_EXIT_EVENT, { recordingId: 'rec-0000000000001-0000', state: 'recording' })
}

function renderDialog() {
  return render(
    <LanguageProvider>
      <MeetingExitDialog />
    </LanguageProvider>,
  )
}

const choice = (host: FakeHost) =>
  host.calls.find((call) => call.command === 'meeting_exit_choice')

afterEach(() => {
  cleanup()
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
})

describe('closing the window while a recording runs', () => {
  it('asks, and starts with the answer that keeps the recording', async () => {
    const host = installHost()
    renderDialog()
    // Nothing is on screen until the host reports a blocked close.
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument()

    await requestExit(host)

    const dialog = await screen.findByRole('dialog', { name: '录音还在进行' })
    expect(dialog).toHaveAttribute('aria-modal', 'true')
    expect(dialog).toHaveTextContent(
      '关闭窗口会结束这场录音。你可以继续录音，或者先结束并保存再退出。',
    )
    expect(within(dialog).getByRole('button', { name: '继续录音' })).toHaveFocus()
    expect(within(dialog).getByRole('button', { name: '结束并退出' })).toBeInTheDocument()
  })

  it('keeps the recording when the user says so', async () => {
    const host = installHost()
    renderDialog()
    await requestExit(host)

    const user = userEvent.setup()
    await user.click(await screen.findByRole('button', { name: '继续录音' }))

    await waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument())
    expect(choice(host)?.args).toEqual({ action: 'continue' })
  })

  it('ends the recording when the user says so', async () => {
    const host = installHost()
    renderDialog()
    await requestExit(host)

    const user = userEvent.setup()
    await user.click(await screen.findByRole('button', { name: '结束并退出' }))

    await waitFor(() => expect(choice(host)).toBeDefined())
    // The host saves and closes the window; the page only sends the answer.
    expect(choice(host)?.args).toEqual({ action: 'stop' })
  })

  it('treats Esc as "keep recording"', async () => {
    const host = installHost()
    renderDialog()
    await requestExit(host)

    const user = userEvent.setup()
    await screen.findByRole('dialog', { name: '录音还在进行' })
    await user.keyboard('{Escape}')

    await waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument())
    expect(choice(host)?.args).toEqual({ action: 'continue' })
  })

  it('stays up and says what went wrong when the answer is refused', async () => {
    const host = installHost({
      meeting_exit_choice: () => {
        throw { code: 'meeting_busy', message: 'the recorder is busy' }
      },
    })
    renderDialog()
    await requestExit(host)

    const user = userEvent.setup()
    await user.click(await screen.findByRole('button', { name: '继续录音' }))

    expect(await screen.findByRole('alert')).toHaveTextContent('这个会议正在使用中。')
    // The window is still open and the recording is still running.
    expect(screen.getByRole('dialog', { name: '录音还在进行' })).toBeInTheDocument()
  })

  it('lets go of the event when it goes away', async () => {
    const host = installHost()
    const { unmount } = renderDialog()
    await waitFor(() => expect(host.listening(MEETING_EXIT_EVENT)).toBe(true))

    unmount()

    await waitFor(() => expect(host.listening(MEETING_EXIT_EVENT)).toBe(false))
    expect(host.calls.map((call) => call.command)).toContain('plugin:event|unlisten')
  })

  it('never subscribes where there is no host to ask', () => {
    // jsdom and the fixture pages: no `__TAURI_INTERNALS__`, so `listenHost`
    // would reject. Rendering must not reach for it at all.
    const listen = vi.spyOn(hostModule, 'listenHost')
    renderDialog()
    expect(listen).not.toHaveBeenCalled()
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument()
  })
})

describe('the shell mounts the close question once', () => {
  it('shows it above whichever page is open', async () => {
    const host = installHost({
      meeting_recording_snapshot: {
        recordingId: 'rec-0000000000001-0000',
        meetingId: 'mtg-0000000000001-0000',
        mode: 'dual',
        state: 'recording',
        activeMs: 30_000,
        micLevel: 0,
        systemLevel: 0,
        errors: [],
        revision: 4,
      },
    })
    render(
      <MemoryRouter initialEntries={['/library']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    await requestExit(host)

    await screen.findByRole('dialog', { name: '录音还在进行' })
    expect(screen.getAllByRole('dialog', { name: '录音还在进行' })).toHaveLength(1)
  })
})
