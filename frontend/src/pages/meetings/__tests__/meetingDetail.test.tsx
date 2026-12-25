import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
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
  /**
   * Explicit lines per version, for tests about times: generated lines are one
   * second long and start at zero, which leaves no room for a gap.
   */
  lines?: Record<number, { startMs: number; endMs: number; text: string }[]>
  /** Position the host reports for `play`, then one per `status` read. */
  playback?: { play: number; status?: number[] }
  /** What the host answers before anything was asked: an ended player, say. */
  playbackState?: { state: string; positionMs?: number }
  /** Refuse `play` with this stable code, as a busy host does. */
  failPlay?: string
  /** The host's `recordingMode` enum value. */
  mode?: string
  /** Where `meeting_export_audio` puts the copied WAV. */
  exportPath?: string
  /** Refuse a folder reveal, as a file manager that refuses the path would. */
  revealFail?: boolean
  /** Override the meeting title, e.g. a legacy unnamed placeholder. */
  meetingTitle?: string
}

/**
 * A host that pages its transcripts the way `meeting_transcript` does, so a
 * test can tell a page request from a fresh first page.
 */
function installHost(options: HostOptions = {}): Call[] {
  const totals = options.totals ?? { 1: 1 }
  const versions = Object.keys(totals).map(Number)
  const calls: Call[] = []
  // What the host would say about playback if asked: the page only mirrors it.
  const playing = {
    state: options.playbackState?.state ?? 'idle',
    positionMs: options.playbackState?.positionMs ?? 0,
  }
  const internals = {
    invoke: async (command: string, args?: Record<string, unknown>) => {
      calls.push({ command, args })
      switch (command) {
        case 'meeting_detail':
          return {
            meeting: {
              ...meeting,
              title: options.meetingTitle ?? meeting.title,
              recordingMode: options.mode ?? meeting.recordingMode,
            },
            activeJob: null,
            transcriptVersions: versions.map((version) => ({
              meetingId: MEETING_ID,
              version,
              model: 'whisper-small',
              language: 'zh',
              createdAt: '',
            })),
          }
        case 'meeting_playback': {
          const action = String(args?.action ?? '')
          if (action === 'play') {
            if (options.failPlay) throw { code: options.failPlay, message: options.failPlay }
            playing.state = 'playing'
            // `play` with a position starts there, as the host does.
            playing.positionMs =
              typeof args?.positionMs === 'number'
                ? Number(args.positionMs)
                : (options.playback?.play ?? 0)
          } else if (action === 'pause') {
            playing.state = 'paused'
          } else if (action === 'seek') {
            playing.state = playing.state === 'idle' ? 'paused' : playing.state
            playing.positionMs = Number(args?.positionMs ?? 0)
          } else if (action === 'status' && options.playback?.status?.length) {
            playing.state = 'playing'
            playing.positionMs = options.playback.status.shift() as number
          }
          return { meetingId: MEETING_ID, durationMs: meeting.durationMs, ...playing }
        }
        case 'meeting_transcript': {
          const version = Number(args?.version ?? 1)
          const limit = Number(args?.limit ?? 500)
          const offset = Number(args?.offset ?? 0)
          if (options.failMore && offset > 0) {
            throw { code: options.failMore, message: options.failMore }
          }
          const explicit = options.lines?.[version]
          const total = explicit ? explicit.length : (totals[version] ?? 0)
          const end = Math.min(offset + limit, total)
          const segments = []
          for (let index = offset + 1; index <= end; index += 1) {
            const line = explicit?.[index - 1]
            segments.push({
              segmentId: `seg-${version}-${index}`,
              startMs: line ? line.startMs : (index - 1) * 1000,
              endMs: line ? line.endMs : index * 1000,
              text: line ? line.text : `v${version} seg ${index}`,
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
          return meeting
        case 'meeting_set_summary_requested':
          return true
        case 'meeting_recording_snapshot':
          return options.recording ?? idle
        case 'meeting_export_audio':
          return options.exportPath ?? null
        case 'library_reveal':
          if (options.revealFail) throw new Error('Finder 拒绝访问')
          return null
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
  window.localStorage.clear()
  document.documentElement.lang = 'zh-CN'
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
})

describe('leaving a meeting', () => {
  it('goes back to the history list, while loading and once loaded', async () => {
    installHost()
    renderAt(`/meetings/${MEETING_ID}`)

    // Before the meeting is read: the page still offers the one way out, and it
    // points at the archive. `/meetings` is the recorder, not the list.
    const loading = screen.getByRole('link', { name: /返回会议/ })
    expect(loading).toHaveAttribute('href', '/meetings/history')
    expect(screen.getByText('正在读取会议…')).toBeInTheDocument()

    // And once it lands: the same target. The reader goes back to the list they
    // opened the meeting from, which keeps its own filter and position.
    await screen.findByText('v1 seg 1')
    expect(screen.getByRole('link', { name: /返回会议/ })).toHaveAttribute(
      'href',
      '/meetings/history',
    )
  })
})

describe('meeting title', () => {
  it('shows a legacy untitled placeholder localized in English', async () => {
    window.localStorage.setItem('anvil.language', 'en-US')
    installHost({ meetingTitle: '未命名' })
    renderAt(`/meetings/${MEETING_ID}`)
    await waitFor(() => expect(document.documentElement.lang).toBe('en-US'))
    expect(
      await screen.findByRole('heading', { level: 1, name: 'Untitled meeting' }),
    ).toBeInTheDocument()
    expect(screen.queryByRole('heading', { level: 1, name: '未命名' })).toBeNull()
  })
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
    // Stopping asks the same question as the record page, so the notes promise
    // is not silently lost when the reader is on the meeting detail instead.
    await userEvent.click(await screen.findByRole('button', { name: '结束并保存' }))
    await waitFor(() => {
      const stop = calls.find((call) => call.command === 'meeting_stop')
      expect((stop?.args as { recordingId?: string })?.recordingId).toBe('rec-live')
    })
  })

  it('asks the notes question when stopping from the detail page', async () => {
    const calls = installHost({
      recording: snapshot({
        recordingId: 'rec-live',
        meetingId: MEETING_ID,
        mode: 'dual',
        state: 'recording',
        activeMs: 65_000,
        revision: 9,
      }),
    })
    renderAt(`/meetings/${MEETING_ID}`)

    await screen.findByText('v1 seg 1')
    await userEvent.click(await screen.findByRole('button', { name: '结束' }))
    await userEvent.click(await screen.findByRole('button', { name: '结束并生成纪要' }))
    await waitFor(() => {
      const request = calls.find((call) => call.command === 'meeting_set_summary_requested')
      expect(request?.args).toEqual({ meetingId: MEETING_ID, requested: true })
    })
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

/** The play button is the only way into playback from this page. */
const startPlayback = () => userEvent.click(screen.getByRole('button', { name: '播放' }))

const activeLine = (container: HTMLElement) =>
  container.querySelector('.mtg-segment-row.is-active .mtg-segment-text')?.textContent ?? null

describe('the line the audio is inside', () => {
  it('does not treat the resting position as the first line', async () => {
    installHost({ lines: { 1: [{ startMs: 0, endMs: 1000, text: 'first line' }] } })
    const { container } = renderAt(`/meetings/${MEETING_ID}`)

    await screen.findByText('first line')
    // The player's resting 0 is the absence of a position, not the first second
    // of the recording: a fresh page must not paint its first line as current.
    expect(container.querySelector('.mtg-segment-row.is-active')).toBeNull()

    await startPlayback()
    await waitFor(() => expect(activeLine(container)).toBe('first line'))
  })

  it('drops the mark in a gap and picks it up on the next line', async () => {
    installHost({
      lines: {
        1: [
          { startMs: 0, endMs: 1000, text: 'first line' },
          { startMs: 3000, endMs: 4000, text: 'second line' },
        ],
      },
      playback: { play: 500, status: [2000, 3500] },
    })
    const { container } = renderAt(`/meetings/${MEETING_ID}`)
    await screen.findByText('first line')

    await startPlayback()
    await waitFor(() => expect(activeLine(container)).toBe('first line'))
    // 1.0s–3.0s has no line: the previous mark must not stay behind.
    await waitFor(() => expect(container.querySelector('.mtg-segment-row.is-active')).toBeNull(), { timeout: 3000 })
    await waitFor(() => expect(activeLine(container)).toBe('second line'), { timeout: 3000 })
  })

  it('moves the mark at a shared boundary and clears it past the end', async () => {
    installHost({
      lines: {
        1: [
          { startMs: 0, endMs: 1000, text: 'first line' },
          { startMs: 1000, endMs: 2000, text: 'second line' },
        ],
      },
      playback: { play: 900, status: [1000, 2000] },
    })
    const { container } = renderAt(`/meetings/${MEETING_ID}`)
    await screen.findByText('first line')

    await startPlayback()
    await waitFor(() => expect(activeLine(container)).toBe('first line'))
    // 1000ms is the second line's first millisecond, not the first line's last.
    await waitFor(() => expect(activeLine(container)).toBe('second line'), { timeout: 3000 })
    // The last line ends at 2000ms; past it there is no current line at all.
    await waitFor(() => expect(container.querySelector('.mtg-segment-row.is-active')).toBeNull(), { timeout: 3000 })
  })

  it('derives the mark from the version on screen', async () => {
    installHost({
      totals: { 1: 1, 2: 1 },
      lines: {
        1: [{ startMs: 0, endMs: 5000, text: 'v1 line' }],
        2: [{ startMs: 20_000, endMs: 25_000, text: 'v2 line' }],
      },
      playback: { play: 500 },
    })
    const { container } = renderAt(`/meetings/${MEETING_ID}`)
    await screen.findByText('v1 line')
    await startPlayback()
    await waitFor(() => expect(activeLine(container)).toBe('v1 line'))

    await userEvent.selectOptions(screen.getByRole('combobox', { name: '转写版本' }), '2')
    await screen.findByText('v2 line')
    // The other version has nothing at 0.5s: the old mark does not carry over.
    expect(container.querySelector('.mtg-segment-row.is-active')).toBeNull()
  })

  it('follows the line until the reader scrolls away', async () => {
    const scrolled: string[] = []
    const proto = Element.prototype as unknown as {
      scrollIntoView?: (options?: ScrollIntoViewOptions) => void
    }
    const original = proto.scrollIntoView
    proto.scrollIntoView = function scrollIntoView(this: Element) {
      scrolled.push(this.getAttribute('data-segment-id') ?? '')
    }
    try {
      installHost({
        lines: {
          1: [
            { startMs: 0, endMs: 1000, text: 'first line' },
            { startMs: 1000, endMs: 2000, text: 'second line' },
          ],
        },
        playback: { play: 500, status: [1500] },
      })
      const { container } = renderAt(`/meetings/${MEETING_ID}`)
      await screen.findByText('first line')

      await startPlayback()
      await waitFor(() => expect(scrolled).toEqual(['seg-1-1']))

      // Scrolling is the reader taking the position back: the next line changes
      // the mark but must not pull the view with it.
      fireEvent.wheel(container.querySelector('.mtg-segments') as Element)
      await waitFor(() => expect(activeLine(container)).toBe('second line'), { timeout: 3000 })
      expect(scrolled).toEqual(['seg-1-1'])
    } finally {
      proto.scrollIntoView = original
    }
  })
})

describe('starting from a line after the audio has ended', () => {
  // The regression: after the file played to its end the host keeps a finished
  // player, `seek` on it answers with a stale conflict, and the page showed
  // "this recording already ended" over clocks frozen at 00:00. The reader asked
  // to hear the line from 01:19, which is a new playback, not a seek.
  const lines = {
    1: [
      { startMs: 0, endMs: 5_000, text: 'first line' },
      { startMs: 79_000, endMs: 85_000, text: 'last line' },
    ],
  }
  const asked = (calls: Call[], action: string) =>
    calls.filter(
      (call) => call.command === 'meeting_playback' && String(call.args?.action ?? '') === action,
    )

  it('starts a new playback at the stamp instead of seeking a finished player', async () => {
    const calls = installHost({ lines, playbackState: { state: 'finished', positionMs: 85_000 } })
    const { container } = renderAt(`/meetings/${MEETING_ID}`)
    await screen.findByText('last line')

    await userEvent.click(screen.getByRole('button', { name: '[01:19]' }))

    // Nothing was sent to the ended player; the host was asked to play from the
    // place the reader pointed at.
    expect(asked(calls, 'seek')).toHaveLength(0)
    const plays = asked(calls, 'play')
    expect(plays).toHaveLength(1)
    expect(plays[0].args?.positionMs).toBe(79_000)
    // And the line under the stamp is the current one again.
    await waitFor(() => expect(activeLine(container)).toBe('last line'))
    expect(screen.queryByRole('alert')).not.toBeInTheDocument()
  })

  it('still seeks while the audio is running', async () => {
    const calls = installHost({ lines, playback: { play: 500 } })
    const { container } = renderAt(`/meetings/${MEETING_ID}`)
    await screen.findByText('first line')

    await startPlayback()
    await waitFor(() => expect(activeLine(container)).toBe('first line'))

    await userEvent.click(screen.getByRole('button', { name: '[01:19]' }))
    await waitFor(() => expect(asked(calls, 'seek')).toHaveLength(1))
    expect(asked(calls, 'seek')[0].args?.positionMs).toBe(79_000)
    // One play for the whole interaction: a seek is not restarted.
    expect(asked(calls, 'play')).toHaveLength(1)
    await waitFor(() => expect(activeLine(container)).toBe('last line'))
  })

  it('reports a start the host refuses, the way a refused seek was reported', async () => {
    // No player yet, and the host will not open one: the failure belongs in the
    // same banner as before this change, not silently in the console.
    installHost({ lines, failPlay: 'recording_busy' })
    renderAt(`/meetings/${MEETING_ID}`)
    await screen.findByText('last line')

    await userEvent.click(screen.getByRole('button', { name: '[01:19]' }))
    expect(await screen.findByRole('alert')).toHaveTextContent('已经有一个录音在进行。')
  })
})

describe('exporting the meeting recording', () => {
  const savedPath = 'D:/Users/A/Music/产品周会.wav'

  it('offers to open the folder of a saved recording', async () => {
    const calls = installHost({ exportPath: savedPath })
    renderAt(`/meetings/${MEETING_ID}`)
    await screen.findByText('v1 seg 1')

    await userEvent.click(screen.getByRole('button', { name: '导出录音' }))
    const notice = await screen.findByText(`录音已保存到 ${savedPath}`)
    expect(notice.closest('[role="status"]')).toHaveTextContent('打开文件夹')
    await userEvent.click(screen.getByTestId('meeting-export-reveal'))
    await waitFor(() => {
      const reveal = calls.find((call) => call.command === 'library_reveal')
      expect(reveal?.args).toEqual({ path: savedPath })
    })
  })

  it('reports when the saved recording folder cannot be opened', async () => {
    const calls = installHost({ exportPath: savedPath, revealFail: true })
    renderAt(`/meetings/${MEETING_ID}`)
    await screen.findByText('v1 seg 1')

    await userEvent.click(screen.getByRole('button', { name: '导出录音' }))
    await userEvent.click(await screen.findByTestId('meeting-export-reveal'))
    await waitFor(() => expect(calls.some((call) => call.command === 'library_reveal')).toBe(true))
    expect(await screen.findByRole('alert')).toHaveTextContent('无法打开文件夹：Finder 拒绝访问')
  })
})

describe('the meeting header', () => {
  it('reads the four facts as one line of secondary text', async () => {
    installHost()
    renderAt(`/meetings/${MEETING_ID}`)
    await screen.findByText('v1 seg 1')

    const meta = document.querySelector('.mtg-meta-row') as HTMLElement
    // The mode is a host enum, so it reads in words instead of leaking `DUAL`.
    expect(meta).toHaveTextContent('麦克风＋系统声音')
    expect(meta.textContent ?? '').not.toMatch(/DUAL/i)
    // One line of text, not four equally weighted chips.
    expect(meta.querySelectorAll('.mtg-badge')).toHaveLength(0)
    // The stored duration keeps its own precision (30 minutes, not "半小时").
    expect(meta).toHaveTextContent('30:00')
  })

  it('shows a mode it does not know exactly as the host wrote it', async () => {
    installHost({ mode: 'stereo' })
    renderAt(`/meetings/${MEETING_ID}`)
    await screen.findByText('v1 seg 1')

    const meta = document.querySelector('.mtg-meta-row') as HTMLElement
    expect(meta).toHaveTextContent('stereo')
    // An unknown mode must not be dressed up as one of the two known ones.
    expect(meta.textContent ?? '').not.toContain('麦克风')
  })
})

describe('a version with no lines', () => {
  it('closes the card up around one line of text', async () => {
    installHost({ totals: { 1: 0 } })
    const { container } = renderAt(`/meetings/${MEETING_ID}`)

    expect(await screen.findByText('这一版转写没有内容。')).toBeInTheDocument()
    // Nothing to tick, so nothing offers a selection that cannot exist.
    expect(screen.queryByRole('button', { name: '多选' })).not.toBeInTheDocument()
    expect(container.querySelector('.mtg-segments')).toBeNull()
  })
})

describe('choosing several lines', () => {
  it('puts the focus on the way out and counts what was ticked', async () => {
    installHost({ totals: { 1: 3 } })
    const { container } = renderAt(`/meetings/${MEETING_ID}`)
    await screen.findByText('v1 seg 1')

    await userEvent.click(screen.getByRole('button', { name: '多选' }))
    const cancel = screen.getByRole('button', { name: '取消多选' })
    // The button that opened the mode is gone: focus has to land on the exit.
    expect(document.activeElement).toBe(cancel)
    // The bar explains the boxes before anything is ticked.
    expect(container.querySelector('.mtg-bulk-bar')).toHaveTextContent('勾选要删除的句子')

    await userEvent.click(screen.getAllByRole('checkbox')[0])
    expect(container.querySelector('.mtg-bulk-bar')).toHaveTextContent('已选 1 句')
  })
})
