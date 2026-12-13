// Following the meeting while it is being transcribed.
//
// The live pass publishes whole sentences, sometimes out of order, and the page
// has to place them by the moment they cover, keep the reader's place when they
// scroll up or select a sentence, and still offer the way back to the newest
// line. Everything here is asserted against a host that hands back fragments on
// its own schedule.

import { act, cleanup, fireEvent, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { AppRoutes } from '../../../App'
import type { TauriInternals } from '../../../host/tauri'
import type { LiveLine, Meeting, RecordingSnapshot } from '../../../meetings/client'

const MEETING_ID = 'mtg-0000000000001-0000'

function meeting(overrides: Partial<Meeting> = {}): Meeting {
  return {
    id: MEETING_ID,
    title: '新会议 10:30',
    source: 'recorded',
    createdAt: '2026-12-13T02:30:00Z',
    updatedAt: '2026-12-13T02:30:00Z',
    durationMs: 42_000,
    audioState: 'ready',
    audioRelPath: 'audio.wav',
    activeTranscriptVersion: 0,
    lastErrorCode: '',
    recordingMode: 'dual',
    inputDevice: '',
    outputDevice: '',
    ...overrides,
  }
}

function recording(): RecordingSnapshot {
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

interface Options {
  /** The preparation column instead of a running recording. */
  idle?: boolean
  /** Publish one more "第N句" every time the page asks. */
  lines?: number
  /** Hand back these batches in order, one per ask. */
  batches?: LiveLine[][]
  /** Say the pass is behind, from this ask onwards. */
  laggingFrom?: number
  /** What the file dialog answers. */
  pick?: () => string | null
  /** What the import answers. Throwing is a refused file. */
  importError?: { code: string; message: string }
}

function installHost(options: Options = {}) {
  const calls: Array<{ command: string; args?: Record<string, unknown> }> = []
  let live = options.idle === true ? IDLE : recording()
  let asks = 0
  let published = 0

  const internals = {
    invoke: async (command: string, args?: Record<string, unknown>) => {
      calls.push({ command, args })
      switch (command) {
        case 'meeting_recording_snapshot':
          return live
        case 'meeting_stop':
          live = IDLE
          return meeting()
        case 'meeting_levels':
          return { state: live.state, micLevel: 0.2, systemLevel: 0.1, revision: 1 }
        case 'meeting_capabilities':
          return {
            platform: 'windows',
            canCaptureSystem: true,
            canCaptureMicrophone: true,
            canTranscribe: true,
          }
        case 'meeting_devices':
          return [
            { id: 'in-1', name: '内置麦克风', kind: 'input', isDefault: true },
            { id: 'out-1', name: '扬声器', kind: 'output', isDefault: true },
          ]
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
        case 'meeting_live_transcript': {
          asks += 1
          if (options.batches) {
            const batch = options.batches[Math.min(asks - 1, options.batches.length - 1)]
            return { lines: batch, coveredMs: 0 }
          }
          const total = options.lines ?? 0
          published = Math.min(total, published + 1)
          const lines = Array.from({ length: published }, (_, index) => ({
            atMs: (index + 1) * 2_000,
            text: `第${index + 1}句`,
          }))
          const lagging = options.laggingFrom !== undefined && asks >= options.laggingFrom
          return { lines, coveredMs: 0, lagging }
        }
        case 'meeting_pick_audio':
          return options.pick ? options.pick() : null
        case 'meeting_import':
          if (options.importError) throw options.importError
          return meeting({ id: 'mtg-0000000000002-0000', source: 'imported' })
        case 'meeting_cancel_import':
          return null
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

/** Flush the promises an effect already started, on the fake clock. */
async function flush() {
  await act(async () => {
    await vi.advanceTimersByTimeAsync(0)
  })
}

/** Move the fake clock, letting the page's own timers fire in order. */
async function advance(ms: number) {
  await act(async () => {
    await vi.advanceTimersByTimeAsync(ms)
  })
}

/** A scroll box with the measurements jsdom does not compute. */
function mockScrollBox(body: HTMLElement) {
  const writes: number[] = []
  const state = { top: 0 }
  Object.defineProperty(body, 'scrollHeight', { value: 1_000, configurable: true })
  Object.defineProperty(body, 'clientHeight', { value: 200, configurable: true })
  Object.defineProperty(body, 'scrollTop', {
    configurable: true,
    get: () => state.top,
    set: (next: number) => {
      writes.push(next)
      state.top = next
    },
  })
  return { writes, state }
}

afterEach(() => {
  vi.useRealTimers()
  cleanup()
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
})

describe('the rolling transcript', () => {
  it('lays out thirty consecutive sentences in the order they were spoken', async () => {
    vi.useFakeTimers()
    const host = installHost({ lines: 30 })
    const { container } = renderRecordPage()
    await flush()

    for (let step = 0; step < 30; step += 1) await advance(2_000)

    const rows = Array.from(container.querySelectorAll('.mtg-segment-row .mtg-segment-text'))
    expect(rows).toHaveLength(30)
    expect(rows[0].textContent).toBe('第1句')
    expect(rows[29].textContent).toBe('第30句')
    // Every line arrived whole: no line is left half-typed behind a caret.
    expect(container.querySelector('.mtg-caret')).toBeNull()
    expect(host.count('meeting_live_transcript')).toBeGreaterThanOrEqual(30)
  })

  it('places a late fragment by its moment, not by its arrival', async () => {
    vi.useFakeTimers()
    installHost({
      batches: [
        [
          { atMs: 2_000, text: '第一句' },
          { atMs: 6_000, text: '第三句' },
        ],
        // A sentence that finished late is appended to the list as it arrives:
        // it belongs between the two that are already on screen.
        [
          { atMs: 2_000, text: '第一句' },
          { atMs: 6_000, text: '第三句' },
          { atMs: 4_000, text: '第二句' },
        ],
        // The poll replays a moment already on screen: one line, not two. The
        // list the host returns is the whole transcript, so a replay repeats a
        // line rather than replacing the others.
        [
          { atMs: 2_000, text: '第一句' },
          { atMs: 6_000, text: '第三句' },
          { atMs: 4_000, text: '第二句' },
          { atMs: 4_000, text: '重复的第二句' },
        ],
      ],
    })
    const { container } = renderRecordPage()
    await flush()
    await advance(2_000)

    let rows = Array.from(container.querySelectorAll('.mtg-segment-row .mtg-segment-text'))
    expect(rows.map((row) => row.textContent)).toEqual(['第一句', '第二句', '第三句'])

    await advance(2_000)
    rows = Array.from(container.querySelectorAll('.mtg-segment-row .mtg-segment-text'))
    expect(rows.map((row) => row.textContent)).toEqual(['第一句', '第二句', '第三句'])
  })

  it('keeps the reading position when the reader scrolled up, and comes back on request', async () => {
    vi.useFakeTimers()
    installHost({ lines: 30 })
    const { container } = renderRecordPage()
    await flush()

    const body = container.querySelector('.mtg-stage-body') as HTMLElement
    const { writes } = mockScrollBox(body)

    // Scrolled away from the live edge.
    fireEvent.scroll(body)
    expect(screen.getByRole('button', { name: '回到最新' })).toBeInTheDocument()

    writes.length = 0
    await advance(2_000)
    // A new sentence arrived, and the page did not pull the reader off the line.
    expect(writes).toHaveLength(0)

    fireEvent.click(screen.getByRole('button', { name: '回到最新' }))
    expect(writes).toContain(1_000)
    expect(screen.queryByRole('button', { name: '回到最新' })).toBeNull()
  })

  it('does not move a sentence the reader has selected', async () => {
    vi.useFakeTimers()
    installHost({ lines: 30 })
    const { container } = renderRecordPage()
    await flush()

    const body = container.querySelector('.mtg-stage-body') as HTMLElement
    const { writes } = mockScrollBox(body)
    const text = body.querySelector('.mtg-segment-text')?.firstChild as Text
    const range = document.createRange()
    range.selectNodeContents(text)
    const selection = window.getSelection()
    expect(selection).not.toBeNull()
    selection?.removeAllRanges()
    selection?.addRange(range)

    writes.length = 0
    await advance(2_000)
    expect(writes).toHaveLength(0)

    // With the selection dropped and the reader back at the live edge, the page
    // follows again.
    selection?.removeAllRanges()
    await advance(2_000)
    expect(writes.length).toBeGreaterThan(0)
  })

  it('keeps one slot for the waiting note, and the recording state with it', async () => {
    vi.useFakeTimers()
    installHost({ lines: 30, laggingFrom: 3 })
    const { container } = renderRecordPage()
    await flush()

    const slot = container.querySelector('.mtg-live-note')
    expect(slot).not.toBeNull()
    expect(slot?.textContent).toBe('')

    await advance(4_000)
    // The warning appears in the slot that was already there: nothing above the
    // transcript moved, and the meeting is still reported as recording.
    expect(container.querySelector('.mtg-live-note')).toBe(slot)
    expect(slot?.textContent).toMatch(/转写暂时落后于录音/)
    expect(container.querySelector('.mtg-stage-status')?.textContent).toMatch(/录音中/)
  })
})

describe('importing from the preparation column', () => {
  it('treats a dismissed dialog as nothing happening', async () => {
    const host = installHost({ idle: true, pick: () => null })
    renderRecordPage()

    await userEvent.click(await screen.findByRole('button', { name: '导入录音' }))

    expect(host.count('meeting_pick_audio')).toBe(1)
    expect(host.count('meeting_import')).toBe(0)
    expect(screen.queryByRole('alert')).toBeNull()
    expect(screen.getByRole('button', { name: '导入录音' })).toBeEnabled()
  })

  it('treats a cancelled decode as an end, not a failure', async () => {
    const host = installHost({
      idle: true,
      pick: () => 'D:/audio/interview.m4a',
      importError: { code: 'canceled', message: 'canceled' },
    })
    renderRecordPage()

    await userEvent.click(await screen.findByRole('button', { name: '导入录音' }))

    expect(host.count('meeting_import')).toBe(1)
    expect(screen.queryByRole('alert')).toBeNull()
    expect(screen.getByRole('button', { name: '导入录音' })).toBeEnabled()
  })

  it('reports a refused file where the action is', async () => {
    installHost({
      idle: true,
      pick: () => 'D:/audio/notes.txt',
      importError: { code: 'unsupported_audio', message: 'unsupported_audio' },
    })
    renderRecordPage()

    await userEvent.click(await screen.findByRole('button', { name: '导入录音' }))

    expect(await screen.findByText('这个文件不是可读取的音频。')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: '导入录音' })).toBeEnabled()
  })
})

describe('once the file is sealed', () => {
  it('leaves one card with one primary action and no live controls', async () => {
    installHost()
    renderRecordPage()

    await userEvent.click(await screen.findByRole('button', { name: '结束并保存' }))

    const card = await screen.findByRole('region', { name: '录音已保存' })
    // The console is gone: nothing is being captured any more.
    expect(screen.queryByRole('meter', { name: '麦克风' })).toBeNull()
    expect(screen.queryByRole('button', { name: '结束并保存' })).toBeNull()
    expect(screen.queryByRole('button', { name: '暂停' })).toBeNull()
    expect(screen.queryByText('00:42')).toBeNull()
    // And the way in is not back either: this meeting is what the page is about.
    expect(screen.queryByRole('button', { name: '开始录制' })).toBeNull()

    // One primary action: the transcript. The name and the notes are optional
    // work, so they are quiet buttons rather than three equal ones.
    expect(card.querySelectorAll('.mtg-btn-primary')).toHaveLength(1)
    expect(screen.getByRole('link', { name: /查看转写/ })).toHaveClass('mtg-btn-primary')
    expect(screen.getByRole('button', { name: '保存名称' })).toHaveClass('mtg-btn-quiet')
    expect(screen.getByRole('button', { name: '生成纪要' })).toHaveClass('mtg-btn-quiet')
    expect(screen.getByLabelText('会议名称')).toBeInTheDocument()
  })
})
