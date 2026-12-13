import { cleanup, render, screen, waitFor } from '@testing-library/react'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, describe, expect, it } from 'vitest'
import type { TauriInternals } from '../../../host/tauri'
import { LanguageProvider } from '../../../i18n/LanguageProvider'
import { RecordingProvider } from '../../../meetings/RecordingProvider'
import type { RecordingSnapshot } from '../../../meetings/client'
import RecordingDock from '../RecordingDock'

const recording: RecordingSnapshot = {
  recordingId: 'rec-1',
  meetingId: 'mtg-0000000000001-0000',
  mode: 'dual',
  state: 'recording',
  activeMs: 42_000,
  micLevel: 0,
  systemLevel: 0,
  errors: [],
  revision: 3,
}

/** A host that reports one snapshot, so the dock renders what it is given. */
function installHost(snapshot: RecordingSnapshot) {
  const internals = {
    invoke: async (command: string) =>
      command === 'meeting_recording_snapshot' ? snapshot : null,
  }
  ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ =
    internals as unknown as TauriInternals
}

const renderDock = () =>
  render(
    <MemoryRouter initialEntries={['/chat']}>
      <LanguageProvider>
        <RecordingProvider>
          <RecordingDock />
        </RecordingProvider>
      </LanguageProvider>
    </MemoryRouter>,
  )

afterEach(() => {
  cleanup()
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
})

describe('the floating recording control', () => {
  it('carries the state it is in, in the word and on the element', async () => {
    installHost(recording)
    const { container } = renderDock()

    const dock = await waitFor(() => {
      const found = container.querySelector('.mtg-dock')
      if (!found) throw new Error('no dock')
      return found as HTMLElement
    })
    // The stylesheet colours the state word from this attribute; the word itself
    // is the reason the control exists.
    expect(dock.dataset.state).toBe('recording')
    expect(dock.querySelector('.mtg-dock-state')).toHaveTextContent('录音中')
    expect(screen.getByRole('button', { name: '暂停' })).toBeEnabled()
    expect(screen.getByRole('button', { name: '结束' })).toBeEnabled()
  })

  it('says paused, not recording, when the host says paused', async () => {
    installHost({ ...recording, state: 'paused', revision: 4 })
    const { container } = renderDock()

    const dock = await waitFor(() => {
      const found = container.querySelector('.mtg-dock')
      if (!found) throw new Error('no dock')
      return found as HTMLElement
    })
    expect(dock.dataset.state).toBe('paused')
    expect(dock.querySelector('.mtg-dock-state')).toHaveTextContent('已暂停')
    expect(screen.getByRole('button', { name: '继续' })).toBeInTheDocument()
  })
})
