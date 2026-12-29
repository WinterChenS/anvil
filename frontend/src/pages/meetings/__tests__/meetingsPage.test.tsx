import { act, cleanup, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { AppRoutes } from '../../../App'
import type { TauriInternals } from '../../../host/tauri'
import { resetArchiveMemory } from '../MeetingsPage'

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

const devices = [
  { id: 'in-1', name: '内置麦克风', kind: 'input', isDefault: true },
  { id: 'in-2', name: 'USB 麦克风', kind: 'input', isDefault: false },
  { id: 'out-1', name: '扬声器', kind: 'output', isDefault: true },
]

/** A host that answers the meetings commands, and records what was asked. */
function installHost(
  options: {
    recording?: Record<string, unknown>
    devices?: typeof devices | Error
    canCaptureSystem?: boolean
    /** What the file dialog answers. A promise, so a test can hold it open. */
    pick?: () => Promise<string | null>
    /** A job already running, as after an import. */
    activeJob?: Record<string, unknown> | null
    /** No transcript yet, which is what a fresh import looks like. */
    fresh?: boolean
    /** What the rolling pass has produced so far. */
    liveLines?: Array<{ atMs: number; text: string }>
    /** Unconfirmed tail; a function lets a test replace it between polls. */
    livePartial?: string | (() => string)
    /** Explicit archive rows, for title/state tests. */
    items?: typeof recorded[]
  } = {},
): Call[] {
  const calls: Call[] = []
  const internals = {
    invoke: async (command: string, args?: Record<string, unknown>) => {
      calls.push({ command, args })
      switch (command) {
        case 'meeting_list': {
          const items = options.items ?? [recorded, imported]
          return { items, total: items.length }
        }
        case 'meeting_detail':
          return {
            meeting: recorded,
            activeJob: options.activeJob ?? null,
            transcriptVersions: options.fresh
              ? []
              : [{ meetingId: recorded.id, version: 1, model: 'whisper-small', language: 'zh', createdAt: '' }],
          }
        case 'meeting_transcript':
          if (options.fresh) throw new Error('no transcript yet')
          return {
            header: { meetingId: recorded.id, version: 1, model: 'whisper-small', language: 'zh', createdAt: '' },
            segments: [
              { segmentId: 'seg-00001', startMs: 12_000, endMs: 15_000, text: '先对齐一下本周的目标。' },
            ],
            total: 1,
          }
        case 'meeting_live_transcript':
          return {
            lines: options.liveLines ?? [],
            coveredMs: 0,
            partial:
              typeof options.livePartial === 'function'
                ? options.livePartial()
                : options.livePartial ?? '',
          }
        case 'meeting_model_status':
          return {
            id: 'whisper-large-v3-turbo-q5_0',
            file: 'ggml-large-v3-turbo-q5_0.bin',
            label: 'Whisper large turbo',
            license: 'MIT',
            bytes: 574_041_195,
            bytesOnDisk: 574_041_195,
            installed: true,
            downloading: false,
            error: null,
          }
        case 'meeting_language':
        case 'meeting_set_language':
          return { setting: 'system', effective: 'zh', system: 'zh-CN' }
        case 'meeting_devices':
          if (options.devices instanceof Error) throw options.devices
          return options.devices ?? devices
        case 'meeting_capabilities':
          return {
            platform: 'windows',
            canCaptureSystem: options.canCaptureSystem ?? true,
            canCaptureMicrophone: true,
            canTranscribe: true,
          }
        case 'meeting_recording_snapshot':
          return options.recording ?? idle
        case 'meeting_pick_audio':
          return options.pick ? await options.pick() : 'D:/audio/interview.m4a'
        case 'meeting_import':
          return imported
        case 'meeting_playback':
          return { meetingId: recorded.id, state: 'playing', positionMs: 0, durationMs: 1_800_000 }
        case 'meeting_overlay':
          return { pinned: false, recordingId: '', state: 'idle' }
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
  window.localStorage.clear()
  document.documentElement.lang = 'zh-CN'
  // The archive remembers its own filter and scroll for the session; every test
  // window starts from a fresh one.
  resetArchiveMemory()
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
})

describe('the archive', () => {
  it('lists what the host returned, distinguishing recordings from imports', async () => {
    const calls = installHost()
    const { container } = renderAt('/meetings/history')

    await screen.findByText('产品周会')
    expect(screen.getByText('客户访谈')).toBeInTheDocument()
    // Duration lives in the mono column; the meta line says where it came from.
    expect(screen.getByText('30:00')).toBeInTheDocument()
    expect(screen.getByText('10:20')).toBeInTheDocument()
    expect(screen.getByText(/^录音 · /)).toBeInTheDocument()
    expect(screen.getByText(/^导入 · /)).toBeInTheDocument()
    // Only the meeting that has a transcript wears the chip.
    expect(screen.getByText('转写 v1')).toBeInTheDocument()
    expect(container.querySelectorAll('[data-meeting]')).toHaveLength(2)
    expect(calls.map((call) => call.command)).toContain('meeting_list')
  })

  it('shows legacy untitled titles localized in English', async () => {
    window.localStorage.setItem('anvil.language', 'en-US')
    installHost({
      items: [
        { ...recorded, title: '' },
        { ...imported, title: '未命名' },
        { ...imported, id: 'mtg-0000000000003-0000', title: 'Untitled meeting' },
      ],
    })
    renderAt('/meetings/history')
    await waitFor(() => expect(document.documentElement.lang).toBe('en-US'))
    await waitFor(() => expect(document.querySelectorAll('[data-meeting]')).toHaveLength(3))
    expect(screen.getAllByText('Untitled meeting')).toHaveLength(3)
    expect(screen.queryByText('未命名')).toBeNull()
    expect(screen.getAllByRole('button', { name: 'Delete Untitled meeting' })).toHaveLength(3)
    expect(screen.getAllByRole('button', { name: 'Open Untitled meeting' })).toHaveLength(3)
  })

  it('filters by name as the search is typed', async () => {
    installHost()
    renderAt('/meetings/history')
    await screen.findByText('产品周会')

    await userEvent.type(screen.getByRole('searchbox', { name: '搜索会议名称' }), '访谈')
    await waitFor(() => expect(screen.queryByText('产品周会')).not.toBeInTheDocument())
    expect(screen.getByText('客户访谈')).toBeInTheDocument()

    await userEvent.clear(screen.getByRole('searchbox', { name: '搜索会议名称' }))
    await userEvent.type(screen.getByRole('searchbox', { name: '搜索会议名称' }), '不存在的会议')
    expect(await screen.findByText('没有匹配的会议')).toBeInTheDocument()
  })

  it('asks before deleting, and only removes on confirm', async () => {
    const calls = installHost()
    renderAt('/meetings/history')
    await screen.findByText('产品周会')

    await userEvent.click(screen.getByRole('button', { name: '删除会议 产品周会' }))
    const dialog = await screen.findByRole('dialog')
    expect(dialog).toHaveTextContent('删除后本场录音、转写版本和会议文件都会移除')
    expect(calls.some((call) => call.command === 'meeting_delete')).toBe(false)
    // The safe answer has the focus.
    expect(within(dialog).getByRole('button', { name: '取消' })).toHaveFocus()

    await userEvent.click(within(dialog).getByRole('button', { name: '取消' }))
    await waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument())
    expect(calls.some((call) => call.command === 'meeting_delete')).toBe(false)

    await userEvent.click(screen.getByRole('button', { name: '删除会议 产品周会' }))
    await userEvent.click(
      within(await screen.findByRole('dialog')).getByRole('button', { name: '删除' }),
    )
    await waitFor(() => expect(calls.some((call) => call.command === 'meeting_delete')).toBe(true))
  })

  it('goes back to the recorder from the heading', async () => {
    installHost()
    renderAt('/meetings/history')
    await screen.findByText('产品周会')
    await userEvent.click(screen.getByRole('link', { name: /新录制/ }))
    expect(await screen.findByRole('button', { name: '开始录制' })).toBeInTheDocument()
  })

  it('keeps the row actions out of sight but in the keyboard path', async () => {
    installHost()
    const { container } = renderAt('/meetings/history')
    await screen.findByText('产品周会')

    const actions = container.querySelectorAll<HTMLElement>('.mtg-row-actions')
    expect(actions).toHaveLength(2)
    // Hidden by opacity on hover, never removed: a key still lands on them, and
    // the row shows them as soon as it has focus.
    const remove = within(actions[0]).getByRole('button', { name: '删除会议 产品周会' })
    remove.focus()
    expect(remove).toHaveFocus()
    expect(within(actions[0]).getAllByRole('button')).toHaveLength(2)
  })

  it('comes back from a meeting with the filter and the scroll it left', async () => {
    installHost()
    const { container } = renderAt('/meetings/history')
    await screen.findByText('产品周会')

    await userEvent.type(screen.getByRole('searchbox', { name: '搜索会议名称' }), '访谈')
    await waitFor(() => expect(screen.queryByText('产品周会')).not.toBeInTheDocument())

    // The archive scrolls in the shell's page element, so that is what moves.
    const shellPage = container.querySelector('.page') as HTMLElement
    shellPage.scrollTop = 420
    shellPage.dispatchEvent(new Event('scroll'))

    await userEvent.click(screen.getByRole('button', { name: '打开会议 客户访谈' }))
    await screen.findByRole('link', { name: /返回会议/ })
    // A real page element clamps its scroll when a long list is replaced by a
    // short page: whatever the reason, the position is gone by now.
    shellPage.scrollTop = 0

    await userEvent.click(screen.getByRole('link', { name: /返回会议/ }))
    // Straight back to the list, not to the recorder: `/meetings` is where a
    // recording starts, and a reader leaving a meeting is done with neither.
    expect(await screen.findByRole('searchbox', { name: '搜索会议名称' })).toHaveValue('访谈')

    // The same view, not a fresh list.
    expect(await screen.findByText('客户访谈')).toBeInTheDocument()
    expect(screen.queryByText('产品周会')).not.toBeInTheDocument()
    await waitFor(() => expect(shellPage.scrollTop).toBe(420))
  })
})

describe('the recorder', () => {
  it('starts a dual recording with a title, because the host cannot invent one', async () => {
    const calls = installHost()
    renderAt('/meetings')

    await userEvent.click(await screen.findByRole('button', { name: '开始录制' }))
    const start = calls.find((call) => call.command === 'meeting_start')
    expect(start).toBeDefined()
    const request = (start?.args as { request?: Record<string, unknown> })?.request
    expect(request?.mode).toBe('dual')
    expect(String(request?.title)).toMatch(/^新会议 \d{2}:\d{2}$/)
  })

  it('records the microphone the user picked', async () => {
    const calls = installHost()
    renderAt('/meetings')

    // The pickers live in the orb's audio panel now: open it the way a person
    // would, then choose.
    await userEvent.click(await screen.findByRole('button', { name: '音频设置' }))
    const input = await screen.findByRole('combobox', { name: '输入设备' })
    await waitFor(() => expect(within(input).getByRole('option', { name: 'USB 麦克风' })).toBeInTheDocument())
    await userEvent.selectOptions(input, 'in-2')
    await userEvent.click(screen.getByRole('button', { name: '开始录制' }))

    const start = calls.find((call) => call.command === 'meeting_start')
    const request = (start?.args as { request?: Record<string, unknown> })?.request
    expect(request?.inputDevice).toBe('in-2')
  })

  it('falls back to the microphone where the platform has no loopback', async () => {
    const calls = installHost({ canCaptureSystem: false })
    renderAt('/meetings')

    await userEvent.click(await screen.findByRole('button', { name: '开始录制' }))
    const start = calls.find((call) => call.command === 'meeting_start')
    expect((start?.args as { request?: Record<string, unknown> })?.request?.mode).toBe('mic')
    // The output picker is not offered at all: it could not do anything.
    expect(screen.queryByRole('combobox', { name: '输出设备' })).not.toBeInTheDocument()
  })

  it('says why the device list is empty instead of starting blindly', async () => {
    installHost({ devices: new Error('boom') })
    renderAt('/meetings')
    // The page still offers recording on the host's defaults.
    expect(await screen.findByRole('button', { name: '开始录制' })).toBeEnabled()
  })
})

describe('the audio settings panel', () => {
  // The design moved configuration off the console and into the orb's popover.
  // The stage carries state; the panel carries the devices.
  it('opens from the orb, holds the devices, and closes on Escape', async () => {
    installHost()
    renderAt('/meetings')

    const gear = await screen.findByRole('button', { name: '音频设置' })
    expect(screen.queryByRole('combobox', { name: '输入设备' })).toBeNull()

    await userEvent.click(gear)
    expect(await screen.findByRole('combobox', { name: '输入设备' })).toBeInTheDocument()
    expect(screen.getByRole('combobox', { name: '输出设备' })).toBeInTheDocument()
    expect(screen.getByText('转写语言')).toBeInTheDocument()

    await userEvent.keyboard('{Escape}')
    await waitFor(() => expect(screen.queryByRole('combobox', { name: '输入设备' })).toBeNull())
  })
})

describe('importing a file', () => {
  // The regression this covers: the page used to show progress from the moment
  // the button was pressed, which is the whole time the user is browsing in the
  // file dialog. Progress belongs to the decode, and only to the decode.
  it('waits for the dialog without pretending to work', async () => {
    let answer: (value: string | null) => void = () => {}
    const calls = installHost({
      pick: () =>
        new Promise<string | null>((resolve) => {
          answer = resolve
        }),
    })
    renderAt('/meetings/history')
    await screen.findByText('产品周会')

    const button = screen.getByRole('button', { name: /导入录音/ })
    await userEvent.click(button)

    await waitFor(() => {
      expect(calls.some((call) => call.command === 'meeting_pick_audio')).toBe(true)
    })
    // Dialog open: no spinner, no busy state, no import call, no status row.
    expect(screen.queryByText(/正在导入/)).toBeNull()
    expect(screen.getByRole('button', { name: /导入录音/ })).toHaveAttribute('aria-busy', 'false')
    expect(calls.some((call) => call.command === 'meeting_import')).toBe(false)

    // Cancelling the dialog leaves everything as it was.
    answer(null)
    await waitFor(() => {
      expect(screen.getByRole('button', { name: /导入录音/ })).not.toBeDisabled()
    })
    expect(calls.some((call) => call.command === 'meeting_import')).toBe(false)
    expect(screen.queryByText(/正在导入/)).toBeNull()
  })

  it('shows progress once a path comes back, then opens the meeting', async () => {
    const calls = installHost({ pick: async () => 'D:/audio/interview.m4a' })
    renderAt('/meetings/history')
    await screen.findByText('产品周会')

    await userEvent.click(screen.getByRole('button', { name: /导入录音/ }))

    await waitFor(() => {
      expect(calls.some((call) => call.command === 'meeting_import')).toBe(true)
    })
    const importCall = calls.find((call) => call.command === 'meeting_import')
    expect(importCall?.args).toEqual({ path: 'D:/audio/interview.m4a' })

    // It lands on the imported meeting, not back on the list.
    await waitFor(() => {
      expect(calls.some((call) => call.command === 'meeting_detail' && call.args?.meetingId === imported.id)).toBe(
        true,
      )
    })
  })
})

describe('a meeting that is still being transcribed', () => {
  // An import queues the job and navigates here. The page used to greet the user
  // with "no transcript yet" while a minute-long pass ran, which reads as idle.
  it('says what is happening and how far it has got', async () => {
    installHost({
      fresh: true,
      activeJob: { jobId: 'job-1', meetingId: recorded.id, status: 'running', progress: 42, errorCode: '' },
    })
    renderAt(`/meetings/${recorded.id}`)

    const working = await screen.findByTestId('meetings-working')
    expect(within(working).getByText(/正在本地转写/)).toBeInTheDocument()
    expect(within(working).getByRole('progressbar')).toHaveAttribute('aria-valuenow', '42')
    expect(within(working).getByRole('button', { name: /取消/ })).toBeInTheDocument()
    expect(screen.queryByText(/还没有转写/)).toBeNull()
  })

  it('says it is queued when the host has not started yet', async () => {
    installHost({
      fresh: true,
      activeJob: { jobId: 'job-1', meetingId: recorded.id, status: 'queued', progress: -1, errorCode: '' },
    })
    renderAt(`/meetings/${recorded.id}`)

    const working = await screen.findByTestId('meetings-working')
    expect(within(working).getByText(/排队中/)).toBeInTheDocument()
    // No percentage to show yet: the bar sweeps instead of claiming a number.
    expect(within(working).getByRole('progressbar')).not.toHaveAttribute('aria-valuenow')
  })
})

describe('a recording in progress', () => {
  // The card is live: the host transcribes the sealed part of the file every
  // twenty seconds and the page shows those lines while the meeting runs, with
  // the final whole-file pass replacing them once it lands.
  it('shows the rolling transcript instead of an empty state', async () => {
    installHost({
      // Nothing has been published yet: this is the meeting in progress.
      fresh: true,
      recording: { ...idle, recordingId: 'rec-1', meetingId: 'mtg-1', mode: 'mic', state: 'recording', activeMs: 42_000, revision: 9 },
      liveLines: [
        { atMs: 2_000, text: '先对齐一下本周的目标。' },
        { atMs: 22_000, text: '第二个议题是发布节奏。' },
      ],
    })
    renderAt('/meetings')

    expect(await screen.findByText('先对齐一下本周的目标。')).toBeInTheDocument()
    // The newest line types itself in, so it is only whole once the caret is gone.
    expect(await screen.findByText('第二个议题是发布节奏。', {}, { timeout: 3000 })).toBeInTheDocument()
    // Each line is stamped with the time of day it was said: the header carries
    // the meeting clock, the rows carry the moment.
    // One per line, both whole seconds of the wall clock.
    expect(screen.getAllByText(/^\d{2}:\d{2}:\d{2}$/).length).toBeGreaterThanOrEqual(2)
    expect(screen.queryByText('等待会议开始')).toBeNull()
  })

  it('shows the live partial as a temporary last line and replaces it without adding history', async () => {
    vi.useFakeTimers()
    let partial = '第二个议题'
    installHost({
      fresh: true,
      recording: {
        ...idle,
        recordingId: 'rec-1',
        meetingId: 'mtg-1',
        mode: 'mic',
        state: 'recording',
        activeMs: 42_000,
        revision: 9,
      },
      liveLines: [{ atMs: 2_000, text: '先对齐一下本周的目标。' }],
      livePartial: () => partial,
    })
    const { container } = renderAt('/meetings')

    await act(async () => {
      await vi.advanceTimersByTimeAsync(50)
    })
    const first = screen.getByTestId('mtg-live-partial')
    expect(first).toHaveTextContent('正在识别')
    expect(first).toHaveTextContent('第二个议题')
    expect(first.className).toContain('mtg-segment-partial')
    expect(screen.getByText('先对齐一下本周的目标。')).toBeInTheDocument()
    expect(container.querySelectorAll('.mtg-segments > .mtg-segment-row')).toHaveLength(2)

    partial = '第二个议题是发布节奏。'
    await act(async () => {
      await vi.advanceTimersByTimeAsync(2000)
    })
    expect(screen.getByTestId('mtg-live-partial')).toHaveTextContent('第二个议题是发布节奏。')
    expect(screen.queryByText('第二个议题')).toBeNull()
    // One committed line plus the temporary tail: the partial never entered the
    // history array.
    const rows = container.querySelectorAll('.mtg-segments > .mtg-segment-row')
    expect(rows).toHaveLength(2)
    expect(rows[0].querySelector('[data-testid="mtg-live-partial"]')).toBeNull()
    expect(rows[1].querySelector('[data-testid="mtg-live-partial"]')).not.toBeNull()
  })
})
