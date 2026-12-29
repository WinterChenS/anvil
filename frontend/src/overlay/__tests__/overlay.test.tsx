import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import type { TauriInternals } from '../../host/tauri'
import { LanguageProvider } from '../../i18n/LanguageProvider'
import type { Language, LanguageEnvironment } from '../../i18n/language'
import Overlay from '../Overlay'

function environment(initial: Language): LanguageEnvironment {
  return {
    initialLanguage: () => initial,
    storage: {
      load: async () => initial,
      save: async () => {},
    },
    apply: () => {},
  }
}

function installHost(options: { snapshot?: unknown; live?: unknown } = {}) {
  const internals = {
    invoke: async (command: string) => {
      if (command === 'get_preferences') return { resolved: 'dark', language: 'en-US' }
      if (command === 'meeting_overlay_set_collapsed') return true
      if (command === 'meeting_recording_snapshot') return options.snapshot ?? null
      if (command === 'meeting_live_transcript') return options.live ?? { lines: [], coveredMs: 0 }
      return null
    },
  }
  ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ =
    internals as unknown as TauriInternals
}

function renderOverlay(language: Language) {
  return render(
    <LanguageProvider environment={environment(language)}>
      <Overlay />
    </LanguageProvider>,
  )
}

beforeEach(() => {
  window.localStorage.clear()
  window.history.replaceState(null, '', '/?preview=1')
  installHost()
})

afterEach(() => {
  cleanup()
  window.history.replaceState(null, '', '/')
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
})

describe('meeting overlay copy', () => {
  it('renders the card, preview transcript and menu in English', () => {
    const { container } = renderOverlay('en-US')
    expect(screen.getByText('Recording')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Pause recording' })).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Stop recording' })).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Collapse' })).toBeInTheDocument()
    expect(screen.getByText(/The East region migration/)).toBeInTheDocument()
    expect(screen.getByText(/Let's move it to next Tuesday/)).toBeInTheDocument()
    expect(container.querySelector('.ov-card')).toHaveAttribute('title', 'Double-click to open meeting')

    const card = container.querySelector('.ov-card') as HTMLElement
    fireEvent.contextMenu(card)
    expect(screen.getByRole('menuitem', { name: 'Back to main window' })).toBeInTheDocument()
    expect(screen.getByRole('menuitem', { name: 'Pause recording' })).toBeInTheDocument()
    expect(screen.getByRole('menuitem', { name: 'Stop and save' })).toBeInTheDocument()
    expect(document.body.textContent).not.toMatch(/[\u4e00-\u9fff]/)
  })

  it('shows the live partial as the temporary last line in the card', async () => {
    window.history.replaceState(null, '', '/')
    installHost({
      snapshot: {
        recordingId: 'rec-1',
        meetingId: 'mtg-1',
        mode: 'mic',
        state: 'recording',
        activeMs: 5_000,
        micLevel: 0,
        systemLevel: 0,
        errors: [],
        revision: 1,
      },
      live: {
        lines: [{ atMs: 1_000, text: 'Committed line' }],
        coveredMs: 1_000,
        lagging: false,
        partial: 'still decoding',
      },
    })
    const { container } = renderOverlay('en-US')

    await waitFor(() => expect(screen.getByText('still decoding')).toBeInTheDocument())
    const partial = container.querySelector('.ov-line-partial') as HTMLElement
    expect(partial).toHaveTextContent('Recognizing')
    expect(partial).toHaveTextContent('still decoding')
    // The committed line stays above the temporary tail; the partial is not one
    // of the transcript rows in the history.
    const lines = container.querySelectorAll('.ov-lines > .ov-line')
    expect(lines).toHaveLength(2)
    expect(lines[0]).toHaveTextContent('Committed line')
    expect(lines[1]).toBe(partial)
  })

  it('expands and collapses with translated controls', () => {
    const { container } = renderOverlay('en-US')
    fireEvent.click(screen.getByRole('button', { name: 'Collapse' }))
    expect(screen.getByRole('button', { name: 'Expand' })).toBeInTheDocument()
    expect(container.querySelector('.ov-shell')).toHaveAttribute('title', 'Double-click to open meeting')
    expect(document.body.textContent).not.toMatch(/[\u4e00-\u9fff]/)
  })

  it('keeps the Chinese copy when the interface is Chinese', () => {
    renderOverlay('zh-CN')
    expect(screen.getByText('录音中')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: '暂停录音' })).toBeInTheDocument()
    expect(screen.getByRole('button', { name: '结束录音' })).toBeInTheDocument()
    expect(screen.getByRole('button', { name: '缩小' })).toBeInTheDocument()
    expect(screen.getByText('华东区的迁移原计划周五完成，现在卡在对方防火墙策略上。')).toBeInTheDocument()
  })
})
