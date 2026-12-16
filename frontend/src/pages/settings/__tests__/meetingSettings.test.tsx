// 设置 → 会议. The pane exists to make three costs visible: the language the
// recorder listens for, the core the rolling preview holds while a meeting runs,
// and the 547 MB model that has to be fetched once. Each test below drives one of
// them against a host and checks what was asked for and what the user sees.

import { cleanup, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, describe, expect, it } from 'vitest'
import { AppRoutes } from '../../../App'
import type { TauriInternals } from '../../../host/tauri'

interface Call {
  command: string
  args: Record<string, unknown> | undefined
}

function installHost(
  options: {
    installed?: boolean
    downloading?: boolean
    bytesOnDisk?: number
    liveEnabled?: boolean
    pinned?: boolean
    /** The model ships inside the installer instead of being fetched once. */
    bundled?: boolean
  } = {},
): Call[] {
  const calls: Call[] = []
  const model = () => ({
    id: 'whisper-large-v3-turbo-q5_0',
    file: 'ggml-large-v3-turbo-q5_0.bin',
    label: 'Whisper large turbo',
    license: 'MIT',
    bytes: 574_041_195,
    bytesOnDisk: options.bytesOnDisk ?? (options.installed ? 574_041_195 : 0),
    installed: options.installed ?? true,
    downloading: options.downloading ?? false,
    bundled: options.bundled ?? false,
    error: null,
  })
  const internals = {
    invoke: async (command: string, args?: Record<string, unknown>) => {
      calls.push({ command, args })
      switch (command) {
        case 'meeting_language':
          return { setting: 'system', effective: 'zh', system: 'zh-CN' }
        case 'meeting_set_language':
          return { setting: args?.language, effective: String(args?.language), system: 'zh-CN' }
        case 'meeting_live_preview':
          return options.liveEnabled ?? true
        case 'meeting_set_live_preview':
          return args?.enabled
        case 'meeting_model_status':
          return model()
        case 'meeting_model_install':
          return { ...model(), installed: true }
        case 'meeting_overlay':
          return { pinned: options.pinned ?? false, recordingId: '', state: 'idle' }
        case 'meeting_overlay_set_pinned':
          return { pinned: args?.pinned, recordingId: '', state: 'idle' }
        default:
          return null
      }
    },
  }
  ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ =
    internals as unknown as TauriInternals
  return calls
}

function renderAt(path: string) {
  return render(
    <MemoryRouter initialEntries={[path]}>
      <AppRoutes />
    </MemoryRouter>,
  )
}

afterEach(() => {
  cleanup()
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
})

describe('the meeting settings pane', () => {
  it('shows the language the recorder will use and stores a new one', async () => {
    const calls = installHost()
    renderAt('/settings#meeting')

    const select = await screen.findByRole('combobox', { name: '转写语言' })
    expect(select).toHaveValue('system')
    // The pane says what the choice will actually mean before it is made.
    expect(screen.getByText(/系统为 zh-CN/)).toBeInTheDocument()

    await userEvent.selectOptions(select, 'en')
    await waitFor(() => {
      expect(calls.some((call) => call.command === 'meeting_set_language')).toBe(true)
    })
    expect(calls.find((call) => call.command === 'meeting_set_language')?.args).toEqual({ language: 'en' })
  })

  it('turns the rolling preview off, and says what that costs', async () => {
    const calls = installHost({ liveEnabled: true })
    renderAt('/settings#meeting')

    const toggle = await screen.findByRole('switch', { name: '录制时显示滚动文字' })
    expect(toggle).toHaveAttribute('aria-checked', 'true')
    // The honest part: the delay, and the fact that it is not the final text.
    expect(screen.getByText(/滞后约 20–40 秒/)).toBeInTheDocument()

    await userEvent.click(toggle)
    await waitFor(() => {
      expect(calls.some((call) => call.command === 'meeting_set_live_preview')).toBe(true)
    })
    expect(calls.find((call) => call.command === 'meeting_set_live_preview')?.args).toEqual({
      enabled: false,
    })
    await waitFor(() => expect(toggle).toHaveAttribute('aria-checked', 'false'))
  })

  it('reports the model, its size, and offers the download when it is missing', async () => {
    const calls = installHost({ installed: false })
    renderAt('/settings#meeting')

    await screen.findByText('Whisper large turbo')
    expect(screen.getByText(/547 MB · MIT/)).toBeInTheDocument()

    const install = await screen.findByRole('button', { name: /下载模型/ })
    await userEvent.click(install)
    await waitFor(() => {
      expect(calls.some((call) => call.command === 'meeting_model_install')).toBe(true)
    })
    await screen.findByText('已就绪')
  })

  it('shows how far a download has got instead of a spinner', async () => {
    installHost({ installed: false, downloading: true, bytesOnDisk: 287_020_598 })
    renderAt('/settings#meeting')

    await screen.findByText(/正在下载 274 MB \/ 547 MB/)
    expect(screen.getByRole('progressbar')).toHaveAttribute('aria-valuenow', '50')
    expect(screen.getByRole('button', { name: /取消下载/ })).toBeInTheDocument()
  })

  it('keeps the overlay on screen when asked, and explains the edges', async () => {
    const calls = installHost({ pinned: false })
    renderAt('/settings#meeting')

    const toggle = await screen.findByRole('switch', { name: '始终显示' })
    expect(toggle).toHaveAttribute('aria-checked', 'false')
    expect(screen.getByText(/任务栏占用的那一侧不吸附/)).toBeInTheDocument()

    await userEvent.click(toggle)
    await waitFor(() => {
      expect(calls.some((call) => call.command === 'meeting_overlay_set_pinned')).toBe(true)
    })
    await waitFor(() => expect(toggle).toHaveAttribute('aria-checked', 'true'))
  })

  it('says the model is ready once, and keeps where it came from under the name', async () => {
    installHost({ installed: true, bundled: true })
    renderAt('/settings#meeting')

    const card = await screen.findByTestId('settings-meeting-model')
    // One readiness statement in the row. It used to carry two — a pill beside
    // the name and another beside the state — which read as two different facts.
    expect(card.querySelectorAll('.msg-pill')).toHaveLength(1)
    expect(within(card).getAllByText('已就绪')).toHaveLength(1)
    // The title is the field's value and nothing else; the line under it is
    // where the source, the licence and the cost are explained.
    expect(card.querySelector('.msg-row-title')?.textContent).toBe('Whisper large turbo')
    const sub = card.querySelector('.msg-row-sub')?.textContent ?? ''
    expect(sub).toContain('随安装包提供')
    expect(sub).toContain('547 MB')
    expect(sub).toContain('MIT')
  })
})
