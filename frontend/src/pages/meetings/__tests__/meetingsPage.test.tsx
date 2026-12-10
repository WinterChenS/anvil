import { cleanup, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, describe, expect, it } from 'vitest'
import { AppRoutes } from '../../../App'
import type { TauriInternals } from '../../../host/tauri'
import { downloadPercent } from '../MeetingsPage'

interface Call {
  command: string
  args: Record<string, unknown> | undefined
}

const recorded = {
  id: 'mtg-0000000000001-0000',
  title: '产品周会',
  source: 'recorded',
  createdAt: '2026-12-09T02:00:00Z',
  updatedAt: '2026-12-09T02:30:00Z',
  durationMs: 1_800_000,
  audioState: 'ready',
  audioRelPath: 'audio.wav',
  activeTranscriptVersion: 1,
  lastErrorCode: '',
  recordingMode: 'dual',
  inputDevice: '',
  outputDevice: '',
}

const imported = {
  ...recorded,
  id: 'mtg-0000000000002-0000',
  title: '客户访谈',
  source: 'imported',
  durationMs: 620_000,
  activeTranscriptVersion: 0,
  recordingMode: '',
}

const idle = {
  recordingId: '',
  meetingId: '',
  mode: '',
  state: 'idle',
  activeMs: 0,
  micLevel: 0,
  systemLevel: 0,
  errors: [],
  revision: 1,
}

/** A host that answers the meetings commands, and records what was asked. */
function installHost(options: { recording?: Record<string, unknown> } = {}): Call[] {
  const calls: Call[] = []
  const internals = {
    invoke: async (command: string, args?: Record<string, unknown>) => {
      calls.push({ command, args })
      switch (command) {
        case 'meeting_list':
          return { items: [recorded, imported], total: 2 }
        case 'meeting_detail':
          return {
            meeting: recorded,
            activeJob: null,
            transcriptVersions: [
              { meetingId: recorded.id, version: 1, model: 'whisper-small', language: 'zh', createdAt: '' },
            ],
          }
        case 'meeting_transcript':
          return {
            header: { meetingId: recorded.id, version: 1, model: 'whisper-small', language: 'zh', createdAt: '' },
            segments: [
              { segmentId: 'seg-00001', startMs: 12_000, endMs: 15_000, text: '先对齐一下本周的目标。' },
            ],
            total: 1,
          }
        case 'meeting_model_status':
          return {
            id: 'whisper-small-q8_0',
            file: 'ggml-small-q8_0.bin',
            label: 'Whisper small',
            license: 'MIT',
            bytes: 264_464_607,
            bytesOnDisk: 264_464_607,
            installed: true,
            downloading: false,
            error: null,
          }
        case 'meeting_language':
        case 'meeting_set_language':
          return { setting: 'system', effective: 'zh', system: 'zh-CN' }
        case 'meeting_capabilities':
          return {
            platform: 'windows',
            canCaptureSystem: true,
            canCaptureMicrophone: true,
            canTranscribe: true,
          }
        case 'meeting_recording_snapshot':
          return options.recording ?? idle
        case 'meeting_playback':
          return { meetingId: recorded.id, state: 'playing', positionMs: 0, durationMs: 1_800_000 }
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

describe('the meetings screen', () => {
  it('lists what the host returned, distinguishing recordings from imports', async () => {
    const calls = installHost()
    const { container } = renderAt('/meetings')

    await screen.findByText('产品周会')
    expect(screen.getByText('客户访谈')).toBeInTheDocument()
    // Each row says where the audio came from and when, and carries its length
    // in the mono column on the right (one place, not both).
    expect(screen.getByText(/^录音 · /)).toBeInTheDocument()
    expect(screen.getByText(/^导入 · /)).toBeInTheDocument()
    expect(screen.getByText('30:00')).toBeInTheDocument()
    expect(screen.getByText('10:20')).toBeInTheDocument()
    // The transcript badge only on the meeting that has one.
    expect(screen.getByText('转写 v1')).toBeInTheDocument()
    // The installed model is reported ready instead of offering a download.
    expect(screen.getByText(/Whisper small 已就绪/)).toBeInTheDocument()
    // The language control reports what it resolves to.
    expect(screen.getByText(/本次转写将使用：zh/)).toBeInTheDocument()
    expect(calls.map((call) => call.command)).toContain('meeting_list')
    expect(container.querySelectorAll('[data-meeting]')).toHaveLength(2)
  })

  it('starts a dual recording with a title, because the host cannot invent one', async () => {
    const calls = installHost()
    renderAt('/meetings')

    await screen.findByText('产品周会')
    await userEvent.click(screen.getByRole('button', { name: '开始录音' }))

    const start = calls.find((call) => call.command === 'meeting_start')
    expect(start).toBeDefined()
    const request = (start?.args as { request?: Record<string, unknown> })?.request
    expect(request?.mode).toBe('dual')
    expect(String(request?.title)).toMatch(/^新会议 \d{2}:\d{2}$/)
  })

  it('falls back to a microphone-only recording when the platform has no loopback', async () => {
    const calls: Call[] = []
    const internals = {
      invoke: async (command: string, args?: Record<string, unknown>) => {
        calls.push({ command, args })
        if (command === 'meeting_list') return { items: [], total: 0 }
        if (command === 'meeting_model_status') return { installed: true, bytes: 0, bytesOnDisk: 0, label: 'Whisper small', downloading: false, error: null }
        if (command === 'meeting_language') return { setting: 'system', effective: 'zh', system: 'zh-CN' }
        if (command === 'meeting_capabilities')
          return { platform: 'linux', canCaptureSystem: false, canCaptureMicrophone: true, canTranscribe: true }
        if (command === 'meeting_recording_snapshot') return idle
        return null
      },
    }
    ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ =
      internals as unknown as TauriInternals

    renderAt('/meetings')
    await screen.findByText('还没有会议。点「开始录音」，或导入一段已有录音。')
    await userEvent.click(screen.getByRole('button', { name: '开始录音' }))
    // No half-working mode is ever offered: the host refuses dual there.
    await waitFor(() => {
      const start = calls.find((call) => call.command === 'meeting_start')
      expect((start?.args as { request?: Record<string, unknown> })?.request?.mode).toBe('mic')
    })
  })
})

/** The model as the host reports it once nothing is left to download. */
const MODEL_READY = {
  id: 'whisper-small-q8_0',
  file: 'ggml-small-q8_0.bin',
  label: 'Whisper small',
  license: 'MIT',
  bytes: 264_464_607,
  bytesOnDisk: 264_464_607,
  installed: true,
  downloading: false,
  error: null,
}

type Answer = unknown | ((args: Record<string, unknown> | undefined) => unknown)

/** A host whose answers a test can replace one command at a time. */
function installAnswers(overrides: Record<string, Answer>): Call[] {
  const calls: Call[] = []
  const base: Record<string, Answer> = {
    meeting_list: { items: [recorded, imported], total: 2 },
    meeting_model_status: MODEL_READY,
    meeting_language: { setting: 'system', effective: 'zh', system: 'zh-CN' },
    meeting_capabilities: {
      platform: 'windows',
      canCaptureSystem: true,
      canCaptureMicrophone: true,
      canTranscribe: true,
    },
    meeting_devices: [],
    meeting_recording_snapshot: idle,
    meeting_start: idle,
  }
  const internals = {
    invoke: async (command: string, args?: Record<string, unknown>) => {
      calls.push({ command, args })
      const answer = command in overrides ? overrides[command] : base[command]
      return typeof answer === 'function'
        ? (answer as (value: Record<string, unknown> | undefined) => unknown)(args)
        : answer
    },
  }
  ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ =
    internals as unknown as TauriInternals
  return calls
}

const DEVICES = [
  { id: 'in-1', name: '内置麦克风', kind: 'input', isDefault: true },
  { id: 'in-2', name: 'USB 麦克风', kind: 'input', isDefault: false },
  { id: 'out-1', name: '扬声器', kind: 'output', isDefault: true },
]

describe('choosing a device before a recording', () => {
  it('offers the host devices, pre-selecting its defaults, and starts with the chosen input', async () => {
    const calls = installAnswers({ meeting_devices: DEVICES })
    renderAt('/meetings')
    await screen.findByText('产品周会')

    await userEvent.click(screen.getByRole('button', { name: '录音设备' }))

    const input = screen.getByLabelText('输入设备') as HTMLSelectElement
    expect(within(input).getByRole('option', { name: '内置麦克风' })).toBeInTheDocument()
    expect(within(input).getByRole('option', { name: 'USB 麦克风' })).toBeInTheDocument()
    // The host's default is where an untouched panel starts.
    expect(input.value).toBe('in-1')
    const output = screen.getByLabelText('输出设备') as HTMLSelectElement
    expect(within(output).getByRole('option', { name: '扬声器' })).toBeInTheDocument()
    expect(output.value).toBe('out-1')

    await userEvent.selectOptions(input, 'in-2')
    await userEvent.click(screen.getByRole('button', { name: '开始录音' }))

    await waitFor(() => {
      const start = calls.find((call) => call.command === 'meeting_start')
      expect(start).toBeDefined()
    })
    const start = calls.find((call) => call.command === 'meeting_start')
    const request = (start?.args as { request?: Record<string, unknown> })?.request
    expect(request?.mode).toBe('dual')
    expect(request?.inputDevice).toBe('in-2')
    expect(request?.outputDevice).toBe('out-1')
  })

  it('never offers the dual mode where the host cannot capture the system track', async () => {
    const calls = installAnswers({
      meeting_capabilities: {
        platform: 'linux',
        canCaptureSystem: false,
        canCaptureMicrophone: true,
        canTranscribe: true,
      },
    })
    renderAt('/meetings')
    await screen.findByText('产品周会')

    await userEvent.click(screen.getByRole('button', { name: '录音设备' }))
    const mode = screen.getByLabelText('录音模式')
    expect(within(mode).queryByRole('option', { name: '麦克风＋系统声音' })).not.toBeInTheDocument()
    expect(within(mode).getByRole('option', { name: '仅麦克风' })).toBeInTheDocument()
    // The output picker belongs to the mode that needs it.
    expect(screen.queryByLabelText('输出设备')).not.toBeInTheDocument()

    await userEvent.click(screen.getByRole('button', { name: '开始录音' }))
    await waitFor(() => {
      const start = calls.find((call) => call.command === 'meeting_start')
      expect((start?.args as { request?: Record<string, unknown> })?.request?.mode).toBe('mic')
    })
    const start = calls.find((call) => call.command === 'meeting_start')
    const request = (start?.args as { request?: Record<string, unknown> })?.request
    // Nothing is asked of the device the mode does not use.
    expect(request?.outputDevice).toBeUndefined()
  })

  it('reports a device list it could not read, and still starts on the host defaults', async () => {
    const calls = installAnswers({
      meeting_devices: () => {
        throw { code: 'device_unavailable', message: 'no device enumeration' }
      },
    })
    renderAt('/meetings')
    await screen.findByText('产品周会')

    await userEvent.click(screen.getByRole('button', { name: '录音设备' }))
    expect(await screen.findByRole('alert')).toHaveTextContent('音频设备不可用，请检查连接。')

    await userEvent.click(screen.getByRole('button', { name: '开始录音' }))
    await waitFor(() => {
      expect(calls.some((call) => call.command === 'meeting_start')).toBe(true)
    })
    const start = calls.find((call) => call.command === 'meeting_start')
    const request = (start?.args as { request?: Record<string, unknown> })?.request
    expect(request?.mode).toBe('dual')
    expect(request?.inputDevice).toBeUndefined()
  })
})

describe('deleting a meeting', () => {
  it('asks first, and takes the row away only once the dialog is confirmed', async () => {
    const calls = installAnswers({})
    renderAt('/meetings')
    await screen.findByText('产品周会')

    await userEvent.click(screen.getByRole('button', { name: '删除会议 产品周会' }))
    const dialog = await screen.findByRole('dialog', { name: '删除会议 产品周会' })
    expect(dialog).toHaveTextContent('删除后本场录音、转写版本和会议文件都会移除')
    // Nothing has been asked of the host yet.
    expect(calls.some((call) => call.command === 'meeting_delete')).toBe(false)
    // The safe answer is where the keyboard is.
    expect(within(dialog).getByRole('button', { name: '取消' })).toHaveFocus()

    await userEvent.click(within(dialog).getByRole('button', { name: '取消' }))
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument()
    expect(calls.some((call) => call.command === 'meeting_delete')).toBe(false)

    const listed = calls.filter((call) => call.command === 'meeting_list').length
    await userEvent.click(screen.getByRole('button', { name: '删除会议 产品周会' }))
    await userEvent.click(
      within(await screen.findByRole('dialog')).getByRole('button', { name: '删除' }),
    )

    await waitFor(() => {
      expect(calls.filter((call) => call.command === 'meeting_delete')).toHaveLength(1)
      expect(calls.filter((call) => call.command === 'meeting_list').length).toBeGreaterThan(listed)
    })
  })
})

describe('the model download', () => {
  it('floors the percentage and keeps it inside 0–100', () => {
    expect(downloadPercent({ ...MODEL_READY, installed: false, bytes: 1000, bytesOnDisk: 999 })).toBe(99)
    expect(downloadPercent({ ...MODEL_READY, installed: false, bytes: 1000, bytesOnDisk: 0 })).toBe(0)
    expect(downloadPercent({ ...MODEL_READY, installed: false, bytes: 1000, bytesOnDisk: 2000 })).toBe(100)
    // A host that has not said how big the file is cannot be turned into a bar.
    expect(downloadPercent({ ...MODEL_READY, installed: false, bytes: 0, bytesOnDisk: 0 })).toBe(0)
  })

  it('shows how far it got, and cancels on request', async () => {
    const calls = installAnswers({
      meeting_model_status: { ...MODEL_READY, installed: false, downloading: true, bytesOnDisk: 132_232_304 },
      meeting_model_cancel: { ...MODEL_READY, installed: false, downloading: false, bytesOnDisk: 132_232_304 },
    })
    renderAt('/meetings')

    const bar = await screen.findByRole('progressbar')
    expect(bar).toHaveAttribute('aria-valuenow', '50')
    expect(screen.getByText('50% · 252 MB')).toBeInTheDocument()

    await userEvent.click(screen.getByRole('button', { name: '取消下载' }))
    await waitFor(() => {
      expect(calls.some((call) => call.command === 'meeting_model_cancel')).toBe(true)
    })
  })
})

describe('importing a recording', () => {
  it('offers a cancel while the file dialog is open', async () => {
    const calls = installAnswers({
      // The command only returns when the dialog closes, which is what is being
      // cancelled here: a promise that never settles keeps `importing` true.
      meeting_import: () => new Promise(() => {}),
    })
    renderAt('/meetings')
    await screen.findByText('产品周会')

    await userEvent.click(screen.getByRole('button', { name: '导入录音' }))
    await screen.findByText('正在导入…')

    await userEvent.click(screen.getByRole('button', { name: '取消' }))
    await waitFor(() => {
      expect(calls.some((call) => call.command === 'meeting_cancel_import')).toBe(true)
    })
  })
})

describe('one meeting', () => {
  it('shows the transcript with its timestamps and seeks when one is picked', async () => {
    const calls = installHost()
    renderAt('/meetings/mtg-0000000000001-0000')

    await screen.findByText('先对齐一下本周的目标。')
    expect(screen.getByText('[00:12]')).toBeInTheDocument()
    // The version selector names the language the transcript was made in.
    expect(screen.getByRole('combobox', { name: '转写版本' })).toBeInTheDocument()

    await userEvent.click(screen.getByText('先对齐一下本周的目标。'))
    await waitFor(() => {
      const seek = calls.find(
        (call) =>
          call.command === 'meeting_playback' &&
          (call.args as { action?: string })?.action === 'seek',
      )
      expect((seek?.args as { positionMs?: number })?.positionMs).toBe(12_000)
    })
  })

  it('asks for a transcription without naming a language, so the host applies the setting', async () => {
    const calls = installHost()
    renderAt('/meetings/mtg-0000000000001-0000')

    await screen.findByText('先对齐一下本周的目标。')
    await userEvent.click(screen.getByRole('button', { name: '重新转写' }))
    await waitFor(() => {
      const call = calls.find((entry) => entry.command === 'meeting_transcribe')
      expect(call).toBeDefined()
      expect((call?.args as { language?: unknown })?.language).toBeUndefined()
    })
  })
})

describe('recording survives leaving the page', () => {
  it('shows the floating control on another screen while a recording runs', async () => {
    installHost({
      recording: {
        recordingId: 'mtg-0000000000003-0000',
        meetingId: 'mtg-0000000000003-0000',
        mode: 'dual',
        state: 'recording',
        activeMs: 65_000,
        micLevel: 0.1,
        systemLevel: 0.2,
        errors: [],
        revision: 7,
      },
    })
    renderAt('/library')

    const dock = await screen.findByRole('region', { name: '录音控制' })
    // One clock, and the controls the recorder needs from anywhere.
    expect(dock).toHaveTextContent('01:05')
    expect(dock).toHaveTextContent('录音中')
    expect(screen.getByRole('button', { name: '暂停' })).toBeInTheDocument()
    expect(screen.getByRole('button', { name: '结束' })).toBeInTheDocument()
    expect(screen.getByRole('button', { name: '回到会议' })).toBeInTheDocument()
  })

  it('does not duplicate the controls on the meetings page itself', async () => {
    installHost({
      recording: {
        recordingId: 'mtg-0000000000003-0000',
        meetingId: 'mtg-0000000000003-0000',
        mode: 'dual',
        state: 'recording',
        activeMs: 5_000,
        micLevel: 0,
        systemLevel: 0,
        errors: [],
        revision: 3,
      },
    })
    renderAt('/meetings')
    await screen.findByText('产品周会')
    expect(screen.queryByRole('region', { name: '录音控制' })).not.toBeInTheDocument()
  })
})
