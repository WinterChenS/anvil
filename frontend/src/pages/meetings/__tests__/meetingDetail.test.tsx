import { cleanup, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, describe, expect, it } from 'vitest'
import { AppRoutes } from '../../../App'
import type { TauriInternals } from '../../../host/tauri'
import type { RecordingSnapshot } from '../../../meetings/client'

interface Call {
  command: string
  args: Record<string, unknown> | undefined
}

const MEETING_ID = 'mtg-0000000000001-0000'
const OTHER_ID = 'mtg-0000000000002-0000'

const meeting = {
  id: MEETING_ID,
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

const idle: RecordingSnapshot = {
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

function snapshot(overrides: Partial<RecordingSnapshot>): RecordingSnapshot {
  return { ...idle, ...overrides }
}

interface HostOptions {
  recording?: RecordingSnapshot
  /** How many segments each transcript version has. */
  totals?: Record<number, number>
  /** Reject any page past the first with this stable code. */
  failMore?: string
  /** What `meeting_stop` answers; a promise holds the answer back. */
  stop?: () => Promise<unknown> | unknown
}

/**
 * A host that pages its transcripts the way `meeting_transcript` does, so a
 * test can tell a page request from a fresh first page.
 */
function installHost(options: HostOptions = {}): Call[] {
  const totals = options.totals ?? { 1: 1 }
  const versions = Object.keys(totals).map(Number)
  const calls: Call[] = []
  const internals = {
    invoke: async (command: string, args?: Record<string, unknown>) => {
      calls.push({ command, args })
      switch (command) {
        case 'meeting_detail':
          return {
            meeting,
            activeJob: null,
            transcriptVersions: versions.map((version) => ({
              meetingId: MEETING_ID,
              version,
              model: 'whisper-small',
              language: 'zh',
              createdAt: '',
            })),
          }
        case 'meeting_transcript': {
          const version = Number(args?.version ?? 1)
          const limit = Number(args?.limit ?? 500)
          const offset = Number(args?.offset ?? 0)
          if (options.failMore && offset > 0) {
            throw { code: options.failMore, message: options.failMore }
          }
          const total = totals[version] ?? 0
          const end = Math.min(offset + limit, total)
          const segments = []
          for (let index = offset + 1; index <= end; index += 1) {
            segments.push({
              segmentId: `seg-${version}-${index}`,
              startMs: (index - 1) * 1000,
              endMs: index * 1000,
              text: `v${version} seg ${index}`,
            })
          }
          return {
            header: {
              meetingId: MEETING_ID,
              version,
              model: 'whisper-small',
              language: 'zh',
              createdAt: '',
            },
            segments,
            total,
          }
        }
        case 'meeting_stop':
          return options.stop ? await options.stop() : meeting
        case 'meeting_recording_snapshot':
          return options.recording ?? idle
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

const segmentsShown = (container: HTMLElement) =>
  container.querySelectorAll('.mtg-segments > li').length

afterEach(() => {
  cleanup()
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
})

describe('a long transcript', () => {
  it('loads the rest of it a page at a time', async () => {
    const calls = installHost({ totals: { 1: 600 } })
    const { container } = renderAt(`/meetings/${MEETING_ID}`)

    await screen.findByText('v1 seg 1')
    expect(segmentsShown(container)).toBe(500)

    await userEvent.click(screen.getByRole('button', { name: '加载更多' }))
    await screen.findByText('v1 seg 600')
    // The second page is appended, not swapped in for the first.
    expect(segmentsShown(container)).toBe(600)
    expect(screen.getByText('v1 seg 1')).toBeInTheDocument()
    // Nothing left to ask for.
    expect(screen.queryByRole('button', { name: '加载更多' })).not.toBeInTheDocument()

    const asked = calls.filter((call) => call.command === 'meeting_transcript')
    expect(asked.map((call) => (call.args as { offset?: number }).offset)).toEqual([0, 500])
  })

  it('starts over at the first page when the version changes', async () => {
    installHost({ totals: { 1: 600, 2: 3 } })
    const { container } = renderAt(`/meetings/${MEETING_ID}`)

    await screen.findByText('v1 seg 1')
    await userEvent.click(screen.getByRole('button', { name: '加载更多' }))
    await screen.findByText('v1 seg 600')
    expect(segmentsShown(container)).toBe(600)

    await userEvent.selectOptions(screen.getByRole('combobox', { name: '转写版本' }), '2')
    await screen.findByText('v2 seg 1')
    // The pages of the old version do not leak into the new one.
    expect(screen.queryByText('v1 seg 1')).not.toBeInTheDocument()
    expect(segmentsShown(container)).toBe(3)
    expect(screen.queryByRole('button', { name: '加载更多' })).not.toBeInTheDocument()
  })

  it('reports a failed page and keeps the segments already read', async () => {
    installHost({ totals: { 1: 600 }, failMore: 'storage_unavailable' })
    renderAt(`/meetings/${MEETING_ID}`)

    await screen.findByText('v1 seg 1')
    await userEvent.click(screen.getByRole('button', { name: '加载更多' }))

    expect(await screen.findByRole('alert')).toHaveTextContent('存储不可用，请检查数据目录。')
    expect(screen.getByText('v1 seg 1')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: '加载更多' })).toBeEnabled()
  })
})

describe('recording the meeting being read', () => {
  it('puts the live controls in the detail header and stops the host recording', async () => {
    const calls = installHost({
      recording: snapshot({
        recordingId: 'rec-live',
        meetingId: MEETING_ID,
        mode: 'dual',
        state: 'recording',
        activeMs: 65_000,
        gaps: 2,
        gapMs: 900,
        revision: 9,
      }),
    })
    renderAt(`/meetings/${MEETING_ID}`)

    await screen.findByText('v1 seg 1')
    expect(await screen.findByRole('group', { name: '录音控制' })).toBeInTheDocument()
    // The host's 01:05 plus at most one poll of local advance.
    expect(screen.getByText(/^01:0[5-6]$/)).toBeInTheDocument()
    expect(screen.getByRole('button', { name: '暂停' })).toBeInTheDocument()
    // A gap is not silent: the reader is told the recording was patched.
    expect(screen.getByText('录音中有 2 处中断，已用静音补齐')).toBeInTheDocument()

    await userEvent.click(screen.getByRole('button', { name: '结束' }))
    await waitFor(() => {
      const stop = calls.find((call) => call.command === 'meeting_stop')
      expect((stop?.args as { recordingId?: string })?.recordingId).toBe('rec-live')
    })
  })

  it('says it is ending while the host seals the file, and sends one stop', async () => {
    // The third entry to the same stop: the header of the meeting being read.
    let release: (value: unknown) => void = () => {}
    const held = new Promise((resolve) => {
      release = resolve
    })
    const calls = installHost({
      recording: snapshot({
        recordingId: 'rec-live',
        meetingId: MEETING_ID,
        mode: 'dual',
        state: 'recording',
        activeMs: 65_000,
        revision: 9,
      }),
      stop: () => held,
    })
    renderAt(`/meetings/${MEETING_ID}`)

    await userEvent.click(await screen.findByRole('button', { name: '结束' }))
    // Same shared state as the page and the floating control: the button says
    // what is happening and cannot send a second stop.
    const busy = await screen.findByRole('button', { name: '正在结束…' })
    expect(busy).toBeDisabled()
    await userEvent.click(busy)
    expect(calls.filter((call) => call.command === 'meeting_stop')).toHaveLength(1)

    release(meeting)
    await waitFor(() => {
      expect(screen.getByRole('button', { name: '结束' })).toBeEnabled()
    })
    expect(calls.filter((call) => call.command === 'meeting_stop')).toHaveLength(1)
  })

  it('does not borrow the controls of a recording from another meeting', async () => {
    const calls = installHost({
      recording: snapshot({
        recordingId: 'rec-other',
        meetingId: OTHER_ID,
        mode: 'dual',
        state: 'paused',
        activeMs: 5_000,
        revision: 4,
      }),
    })
    renderAt(`/meetings/${MEETING_ID}`)

    await screen.findByText('v1 seg 1')
    // The dock is hidden under `/meetings`; these controls must not appear for
    // a recording that belongs to a different meeting.
    expect(calls.some((call) => call.command === 'meeting_recording_snapshot')).toBe(true)
    expect(screen.queryByRole('group', { name: '录音控制' })).not.toBeInTheDocument()
    expect(screen.queryByRole('button', { name: '继续' })).not.toBeInTheDocument()
  })
})
