// Two sources, two meters.
//
// The page used to draw one ring from the louder of the microphone and the
// system audio. That cannot say which of them is speaking, so these tests hand
// the host two different levels and read the two meters back — one has signal,
// the other stays quiet — and they count the sampling so a second loop cannot
// hide behind the first.

import { act, cleanup, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, describe, expect, it } from 'vitest'
import { AppRoutes } from '../../../App'
import type { TauriInternals } from '../../../host/tauri'
import type { Meeting, RecordingSnapshot } from '../../../meetings/client'

const MEETING_ID = 'mtg-0000000000001-0000'

function meeting(overrides: Partial<Meeting> = {}): Meeting {
  return {
    id: MEETING_ID,
    title: '新会议 10:30',
    source: 'recorded',
    createdAt: '2026-12-13T02:30:00Z',
    updatedAt: '2026-12-13T02:30:00Z',
    durationMs: 42_000,
    audioState: 'recording',
    audioRelPath: 'audio.wav',
    activeTranscriptVersion: 0,
    lastErrorCode: '',
    recordingMode: 'dual',
    inputDevice: '',
    outputDevice: '',
    ...overrides,
  }
}

const DEVICES = [
  { id: 'in-1', name: '内置麦克风', kind: 'input', isDefault: true },
  { id: 'out-1', name: '扬声器', kind: 'output', isDefault: true },
]

/** The host's answer for the two channels, and the state they came from. */
interface Reading {
  micLevel: number
  systemLevel: number
}

interface Options {
  /** A recording already running, in this mode. */
  mode?: 'dual' | 'mic'
  /** Start from the preparation column instead of a running recording. */
  idle?: boolean
  /** What `meeting_levels` answers. Throwing is "no reading". */
  levels?: () => Reading
  /** What `meeting_start` answers. Throwing is a refused start. */
  start?: () => RecordingSnapshot
  canDual?: boolean
}

function recording(overrides: Partial<RecordingSnapshot> = {}): RecordingSnapshot {
  return {
    recordingId: 'rec-live',
    meetingId: MEETING_ID,
    mode: 'dual',
    state: 'recording',
    activeMs: 42_000,
    micLevel: 0,
    systemLevel: 0,
    errors: [],
    gaps: 0,
    gapMs: 0,
    revision: 5,
    ...overrides,
  }
}

const IDLE: RecordingSnapshot = {
  recordingId: '',
  meetingId: '',
  mode: '',
  state: 'idle',
  activeMs: 0,
  micLevel: 0,
  systemLevel: 0,
  errors: [],
  gaps: 0,
  gapMs: 0,
  revision: 0,
}

/** A host that answers the commands the recorder uses, and counts them. */
function installHost(options: Options = {}) {
  const calls: Array<{ command: string; args?: Record<string, unknown> }> = []
  let live =
    options.idle === true
      ? IDLE
      : recording({ mode: options.mode ?? 'dual' })

  const internals = {
    invoke: async (command: string, args?: Record<string, unknown>) => {
      calls.push({ command, args })
      switch (command) {
        case 'meeting_recording_snapshot':
          return live
        case 'meeting_start':
          if (options.start) {
            live = options.start()
            return live
          }
          live = recording({ mode: options.mode ?? 'dual' })
          return live
        case 'meeting_pause':
          live = { ...live, state: 'paused', revision: live.revision + 1 }
          return live
        case 'meeting_resume':
          live = { ...live, state: 'recording', revision: live.revision + 1 }
          return live
        case 'meeting_stop':
          live = IDLE
          return meeting()
        case 'meeting_levels': {
          const reading = options.levels ? options.levels() : { micLevel: 0, systemLevel: 0 }
          return { state: live.state, ...reading, revision: 1 }
        }
        case 'meeting_capabilities':
          return {
            platform: 'windows',
            canCaptureSystem: options.canDual ?? true,
            canCaptureMicrophone: true,
            canTranscribe: true,
          }
        case 'meeting_devices':
          return DEVICES
        case 'meeting_language':
          return { setting: 'system', effective: 'zh', system: 'zh-CN' }
        case 'meeting_detail':
          return { meeting: meeting(), activeJob: null, transcriptVersions: [] }
        case 'meeting_transcript':
          return {
            header: { meetingId: MEETING_ID, version: 1, model: 'whisper-small', language: 'zh', createdAt: '' },
            segments: [],
            total: 0,
          }
        case 'meeting_live_transcript':
          return { lines: [], coveredMs: 0 }
        case 'meeting_artifacts':
          return []
        case 'meeting_summary_requested':
          return false
        case 'meeting_set_summary_requested':
          return true
        default:
          return null
      }
    },
  }
  ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ =
    internals as unknown as TauriInternals

  return {
    calls,
    count: (command: string) => calls.filter((call) => call.command === command).length,
  }
}

function renderRecordPage() {
  return render(
    <MemoryRouter initialEntries={['/meetings']}>
      <AppRoutes />
    </MemoryRouter>,
  )
}

/** Let a poll and its promise settle inside `act`, without fake timers. */
async function settle(ms = 250) {
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, ms))
  })
}

afterEach(() => {
  cleanup()
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
})

describe('the two sources are metered apart', () => {
  it('keeps the system bar quiet when only the microphone has signal', async () => {
    installHost({ levels: () => ({ micLevel: 0.64, systemLevel: 0 }) })
    renderRecordPage()

    const mic = await screen.findByRole('meter', { name: '麦克风' })
    const system = await screen.findByRole('meter', { name: '系统声音' })

    await waitFor(() => expect(mic).toHaveAttribute('aria-valuenow', '64'))
    expect(system).toHaveAttribute('aria-valuenow', '0')
    expect(within(system).getByText('安静')).toBeInTheDocument()
    // The loud channel is not called quiet, and both came from one sample.
    expect(within(mic).queryByText('安静')).toBeNull()
  })

  it('keeps the microphone bar quiet when only the system has signal', async () => {
    installHost({ levels: () => ({ micLevel: 0, systemLevel: 0.81 }) })
    renderRecordPage()

    const mic = await screen.findByRole('meter', { name: '麦克风' })
    const system = await screen.findByRole('meter', { name: '系统声音' })

    await waitFor(() => expect(system).toHaveAttribute('aria-valuenow', '81'))
    expect(mic).toHaveAttribute('aria-valuenow', '0')
    expect(within(mic).getByText('安静')).toBeInTheDocument()
  })

  it('draws one meter when the meeting captures the microphone alone', async () => {
    installHost({ mode: 'mic' })
    renderRecordPage()

    expect(await screen.findByRole('meter', { name: '麦克风' })).toBeInTheDocument()
    // Nothing is being captured from the system, so there is nothing to meter.
    expect(screen.queryByRole('meter', { name: '系统声音' })).toBeNull()
  })

  it('says the reading is missing instead of drawing silence', async () => {
    installHost({
      levels: () => {
        throw { code: 'unknown', message: 'boom' }
      },
    })
    renderRecordPage()

    const mic = await screen.findByRole('meter', { name: '麦克风' })
    await waitFor(() => expect(within(mic).getByText('读数缺失')).toBeInTheDocument())
    expect(mic).not.toHaveAttribute('aria-valuenow')
    expect(within(screen.getByRole('meter', { name: '系统声音' })).getByText('读数缺失')).toBeInTheDocument()
  })
})

describe('pausing a recording', () => {
  it('stops the clock, rests the meters, and offers to continue', async () => {
    installHost({ levels: () => ({ micLevel: 0.5, systemLevel: 0.4 }) })
    renderRecordPage()

    const mic = await screen.findByRole('meter', { name: '麦克风' })
    await waitFor(() => expect(mic).toHaveAttribute('aria-valuenow', '50'))
    // The header carries the meeting's own clock, and the recording is 42s in.
    expect(screen.getByText('00:42')).toBeInTheDocument()

    await userEvent.click(screen.getByRole('button', { name: '暂停' }))

    expect(await screen.findByRole('button', { name: '继续' })).toBeInTheDocument()
    // Held levels are not "still listening": the bar is at rest and says why.
    await waitFor(() => expect(mic).toHaveAttribute('aria-valuenow', '0'))
    expect(within(mic).getByText('已暂停')).toBeInTheDocument()
    // A paused recording does not advance its own clock.
    expect(screen.getByText('00:42')).toBeInTheDocument()

    await userEvent.click(screen.getByRole('button', { name: '继续' }))
    expect(await screen.findByRole('button', { name: '暂停' })).toBeInTheDocument()
    await waitFor(() => expect(mic).toHaveAttribute('aria-valuenow', '50'))
    expect(within(mic).queryByText('已暂停')).toBeNull()
  })
})

describe('the sampling loop', () => {
  it('is one loop through a state change, and it is torn down on exit', async () => {
    const host = installHost({ levels: () => ({ micLevel: 0.3, systemLevel: 0.3 }) })
    const { unmount } = renderRecordPage()
    await screen.findByRole('meter', { name: '麦克风' })

    const sample = async () => {
      const before = host.count('meeting_levels')
      await settle()
      return host.count('meeting_levels') - before
    }

    const first = await sample()
    expect(first).toBeGreaterThanOrEqual(2)
    // A second loop would double this; the window is 250ms at 50ms a sample.
    expect(first).toBeLessThanOrEqual(9)

    // Pausing changes the state of one loop; it must not start another.
    await userEvent.click(screen.getByRole('button', { name: '暂停' }))
    await screen.findByRole('button', { name: '继续' })
    expect(await sample()).toBeLessThanOrEqual(9)

    await userEvent.click(screen.getByRole('button', { name: '继续' }))
    await screen.findByRole('button', { name: '暂停' })
    expect(await sample()).toBeLessThanOrEqual(9)

    unmount()
    expect(await sample()).toBe(0)
  })
})

describe('a recording that cannot start', () => {
  it('reports the missing device and leaves the preparation column usable', async () => {
    installHost({
      idle: true,
      start: () => {
        throw { code: 'device_unavailable', message: 'device_unavailable' }
      },
    })
    renderRecordPage()

    await userEvent.click(await screen.findByRole('button', { name: '开始录制' }))

    expect(await screen.findByText('音频设备不可用，请检查连接。')).toBeInTheDocument()
    // Nothing was captured, so the page is still the way in, not a live console.
    expect(screen.queryByRole('meter', { name: '麦克风' })).toBeNull()
    expect(screen.getByRole('button', { name: '开始录制' })).toBeEnabled()
  })
})
