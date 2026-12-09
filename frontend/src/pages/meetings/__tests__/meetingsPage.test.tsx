import { cleanup, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, describe, expect, it } from 'vitest'
import { AppRoutes } from '../../../App'
import type { TauriInternals } from '../../../host/tauri'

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
    // Both rows say where the audio came from, and the length in a clock.
    expect(screen.getByText(/录音 · 30:00/)).toBeInTheDocument()
    expect(screen.getByText(/导入 · 10:20/)).toBeInTheDocument()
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
