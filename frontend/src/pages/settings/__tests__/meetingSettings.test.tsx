// 设置 → 会议. The pane exists to make three costs visible: the language the
// recorder listens for, the core the rolling preview holds while a meeting runs,
// and the model that has to be fetched once. Each test below drives one of them
// against a host and checks what was asked for and what the user sees.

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
    bundled?: boolean
    /** Include the recommended TinyASR pack and one folded sibling. */
    tinyasr?: boolean
  } = {},
): Call[] {
  const calls: Call[] = []
  const largeId = 'whisper-large-v3-turbo-q5_0'
  const baseId = 'whisper-base-q5_1'
  let finalModel = largeId
  let liveModel = baseId
  const models = () => {
    const installed = options.installed ?? true
    const tinyasr = options.tinyasr
      ? [
          {
            id: 'tinyasr-zh',
            file: 'zh.tzf.gz',
            label: 'TinyASR Chinese (Simplified & Traditional)',
            license: 'GPL-3.0-or-later (tinyasr)',
            bytes: 157_286_400,
            bytesOnDisk: installed && !options.downloading ? 157_286_400 : 0,
            installed: installed && !options.downloading,
            downloading: false,
            bundled: false,
            error: null,
            engine: 'tinyasr',
            recommended: true,
          },
          {
            id: 'tinyasr-ja',
            file: 'ja.tzf.gz',
            label: 'TinyASR Japanese',
            license: 'GPL-3.0-or-later (tinyasr)',
            bytes: 52_428_800,
            bytesOnDisk: installed ? 52_428_800 : 0,
            installed,
            downloading: false,
            bundled: false,
            error: null,
            engine: 'tinyasr',
            recommended: false,
          },
        ]
      : []
    return [
      ...tinyasr,
      {
        id: largeId,
        file: 'ggml-large-v3-turbo-q5_0.bin',
        label: 'Whisper large turbo',
        license: 'MIT',
        bytes: 574_041_195,
        bytesOnDisk:
          options.bytesOnDisk ??
          (options.downloading ? 0 : installed ? 574_041_195 : 0),
        installed: installed && !options.downloading,
        downloading: options.downloading ?? false,
        bundled: options.bundled ?? false,
        error: null,
      },
      {
        id: baseId,
        file: 'ggml-base-q5_1.bin',
        label: 'Whisper base',
        license: 'MIT',
        bytes: 59_707_625,
        bytesOnDisk: installed ? 59_707_625 : 0,
        installed,
        downloading: false,
        bundled: false,
        error: null,
      },
    ]
  }
  const catalog = () => ({
    models: models(),
    finalModel,
    liveModel,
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
        case 'meeting_models':
          return catalog()
        case 'meeting_model_install':
          return catalog()
        case 'meeting_model_select':
          if (args?.role === 'final') finalModel = String(args.modelId)
          if (args?.role === 'live') liveModel = String(args.modelId)
          return catalog()
        case 'meeting_model_delete':
          if (args?.modelId === finalModel) finalModel = baseId
          if (args?.modelId === liveModel) liveModel = largeId
          return catalog()
        case 'meeting_model_cancel':
          return catalog()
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
    expect(screen.getByText(/预览文字只作提示/)).toBeInTheDocument()

    await userEvent.click(toggle)
    await waitFor(() => {
      expect(calls.some((call) => call.command === 'meeting_set_live_preview')).toBe(true)
    })
    expect(calls.find((call) => call.command === 'meeting_set_live_preview')?.args).toEqual({
      enabled: false,
    })
    await waitFor(() => expect(toggle).toHaveAttribute('aria-checked', 'false'))
  })

  it('lists models, reports size, and installs the chosen model by id', async () => {
    const calls = installHost({ installed: false })
    renderAt('/settings#meeting')

    const row = await screen.findByTestId('meeting-model-whisper-large-v3-turbo-q5_0')
    expect(row).toHaveTextContent('Whisper large turbo')
    expect(row).toHaveTextContent('547 MB · MIT')

    const install = within(row).getByRole('button', { name: /下载模型/ })
    await userEvent.click(install)
    await waitFor(() => {
      expect(
        calls.find((call) => call.command === 'meeting_model_install')?.args,
      ).toEqual({ modelId: 'whisper-large-v3-turbo-q5_0' })
    })
    // Asking to download is not the same as having the weights: the old page
    // flashed "model ready" the moment the command returned.
    expect(screen.queryByTestId('settings-meeting-notice')).toBeNull()
    expect(screen.queryByText('模型已就绪')).toBeNull()
  })

  it('recommends the TinyASR pack for the system language and folds the other languages', async () => {
    const calls = installHost({ installed: false, tinyasr: true })
    renderAt('/settings#meeting')

    const hint = await screen.findByTestId('settings-meeting-model-recommended-hint')
    expect(hint).toHaveTextContent('当前系统语言')

    const row = await screen.findByTestId('meeting-model-tinyasr-zh')
    expect(row).toHaveTextContent('TinyASR Chinese (Simplified & Traditional)')
    expect(row).toHaveTextContent('推荐')
    // The size and licence come from the host entry, not from fixed copy.
    expect(row).toHaveTextContent('150 MB · GPL-3.0-or-later (tinyasr)')
    // Recommended first, compatible Whisper models still listed, siblings folded.
    const rows = within(screen.getByTestId('settings-meeting-model-list')).getAllByTestId(/^meeting-model-/)
    expect(rows[0]).toHaveAttribute('data-testid', 'meeting-model-tinyasr-zh')
    expect(screen.getByTestId('meeting-model-whisper-large-v3-turbo-q5_0')).toBeInTheDocument()
    expect(screen.queryByTestId('meeting-model-tinyasr-ja')).toBeNull()

    const more = screen.getByRole('button', { name: '其他语言包（1）' })
    expect(more).toHaveAttribute('aria-expanded', 'false')
    await userEvent.click(more)
    expect(more).toHaveAttribute('aria-expanded', 'true')
    expect(more).toHaveTextContent('收起其他语言包（1）')
    const other = await screen.findByTestId('meeting-model-tinyasr-ja')
    expect(other).toHaveTextContent('50 MB · GPL-3.0-or-later (tinyasr)')

    await userEvent.click(within(row).getByRole('button', { name: /下载模型/ }))
    await waitFor(() => {
      expect(calls.find((call) => call.command === 'meeting_model_install')?.args).toEqual({
        modelId: 'tinyasr-zh',
      })
    })
  })

  it('shows how far a download has got instead of a spinner', async () => {
    installHost({ installed: false, downloading: true, bytesOnDisk: 287_020_598 })
    renderAt('/settings#meeting')

    await screen.findByText(/正在下载 274 MB \/ 547 MB/)
    expect(screen.getByRole('progressbar')).toHaveAttribute('aria-valuenow', '50')
    expect(screen.getByRole('button', { name: /取消下载/ })).toBeInTheDocument()
  })

  it('selects and deletes downloaded models from settings', async () => {
    const calls = installHost({ installed: true })
    renderAt('/settings#meeting')

    const final = await screen.findByRole('combobox', { name: '正式转写模型' })
    await userEvent.selectOptions(final, 'whisper-base-q5_1')
    await waitFor(() => {
      expect(calls.find((call) => call.command === 'meeting_model_select')?.args).toEqual({
        role: 'final',
        modelId: 'whisper-base-q5_1',
      })
    })

    const row = screen.getByTestId('meeting-model-whisper-base-q5_1')
    await userEvent.click(within(row).getByRole('button', { name: '删除' }))
    await waitFor(() => {
      expect(calls.find((call) => call.command === 'meeting_model_delete')?.args).toEqual({
        modelId: 'whisper-base-q5_1',
      })
    })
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

  it('keeps a legacy bundled model labelled as such', async () => {
    installHost({ installed: true, bundled: true })
    renderAt('/settings#meeting')

    const row = await screen.findByTestId('meeting-model-whisper-large-v3-turbo-q5_0')
    expect(within(row).getByText('Whisper large turbo')).toBeInTheDocument()
    expect(row).toHaveTextContent('随安装包提供')
    expect(row).toHaveTextContent('547 MB')
    expect(row).toHaveTextContent('MIT')
  })
})
