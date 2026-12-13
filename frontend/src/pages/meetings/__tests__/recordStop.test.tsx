// Ending a meeting: one press, one stop, and only afterwards the optional work.
//
// The recorder lives in the host, so the ordering this page promises — seal the
// file first, then offer a name and the notes — can only be asserted against a
// fake host that records what was asked and in which order.

import { cleanup, render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, describe, expect, it } from 'vitest'
import { AppRoutes } from '../../../App'
import type { TauriInternals } from '../../../host/tauri'
import { LanguageProvider } from '../../../i18n/LanguageProvider'
import type {
  Artifact,
  Meeting,
  MeetingDetail,
  RecordingSnapshot,
} from '../../../meetings/client'
import { RecordingProvider } from '../../../meetings/RecordingProvider'
import RecordingDock from '../RecordingDock'

interface Call {
  command: string
  args: Record<string, unknown> | undefined
}

const MEETING_ID = 'mtg-0000000000001-0000'

function meeting(overrides: Partial<Meeting> = {}): Meeting {
  return {
    id: MEETING_ID,
    title: '新会议 10:30',
    source: 'recorded',
    createdAt: '2026-12-13T02:30:00Z',
    updatedAt: '2026-12-13T02:30:00Z',
    durationMs: 900_000,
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

function live(overrides: Partial<RecordingSnapshot> = {}): RecordingSnapshot {
  return {
    ...IDLE,
    recordingId: 'rec-live',
    meetingId: MEETING_ID,
    mode: 'dual',
    state: 'recording',
    activeMs: 900_000,
    revision: 12,
    ...overrides,
  }
}

function detailOf(overrides: Partial<Meeting> = {}): MeetingDetail {
  return {
    meeting: meeting(overrides),
    activeJob: null,
    transcriptVersions: [],
  }
}

interface Options {
  /** What `meeting_stop` answers. Throwing rejects the call. */
  stop?: (args: Record<string, unknown> | undefined) => Promise<Meeting | null> | Meeting | null
  /** What the host says about the recording once a stop succeeded. */
  sealed?: RecordingSnapshot
  rename?: (args: Record<string, unknown> | undefined) => Meeting
  artifacts?: () => Artifact[]
  requested?: () => boolean
  requestNotes?: (args: Record<string, unknown> | undefined) => boolean
  detail?: () => MeetingDetail
}

/** A host that answers the meeting commands the record page uses. */
function installHost(options: Options = {}) {
  const calls: Call[] = []
  let recording = true
  const internals = {
    invoke: async (command: string, args?: Record<string, unknown>) => {
      calls.push({ command, args })
      switch (command) {
        case 'meeting_recording_snapshot':
          return recording ? live() : (options.sealed ?? IDLE)
        case 'meeting_stop': {
          const answer = options.stop ? await options.stop(args) : meeting()
          // An empty answer means the host kept recording.
          if (answer) recording = false
          return answer
        }
        case 'meeting_detail':
          return options.detail ? options.detail() : detailOf()
        case 'meeting_transcript':
          return {
            header: {
              meetingId: MEETING_ID,
              version: 1,
              model: 'whisper-small',
              language: 'zh',
              createdAt: '',
            },
            segments: [
              { segmentId: 'seg-1', startMs: 0, endMs: 1_200, text: '短短一句' },
            ],
            total: 1,
          }
        case 'meeting_live_transcript':
          return { lines: [], coveredMs: 0 }
        case 'meeting_levels':
          return { state: 'recording', micLevel: 0, systemLevel: 0, revision: 1 }
        case 'meeting_capabilities':
          return {
            platform: 'windows',
            canCaptureSystem: true,
            canCaptureMicrophone: true,
            canTranscribe: true,
          }
        case 'meeting_devices':
          return []
        case 'meeting_language':
          return { setting: 'auto', effective: 'zh', system: 'zh' }
        case 'meeting_artifacts':
          return options.artifacts ? options.artifacts() : []
        case 'meeting_summary_requested':
          return options.requested ? options.requested() : false
        case 'meeting_set_summary_requested':
          return options.requestNotes ? options.requestNotes(args) : true
        case 'meeting_rename':
          return options.rename
            ? options.rename(args)
            : meeting({ title: String(args?.title ?? '') })
        default:
          return null
      }
    },
  }
  ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ =
    internals as unknown as TauriInternals
  return {
    calls,
    asked: (command: string) => calls.filter((call) => call.command === command),
  }
}

function renderRecordPage() {
  return render(
    <MemoryRouter initialEntries={['/meetings']}>
      <AppRoutes />
    </MemoryRouter>,
  )
}

function renderDock() {
  return render(
    <MemoryRouter initialEntries={['/chat']}>
      <LanguageProvider>
        <RecordingProvider>
          <RecordingDock />
        </RecordingProvider>
      </LanguageProvider>
    </MemoryRouter>,
  )
}

/** A promise a test can hold open, to look at the screen while it is pending. */
function deferred<T>() {
  let resolve!: (value: T) => void
  let reject!: (error: unknown) => void
  const promise = new Promise<T>((done, fail) => {
    resolve = done
    reject = fail
  })
  return { promise, resolve, reject }
}

afterEach(() => {
  cleanup()
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
})

describe('ending a recording', () => {
  it('stops the host on the first press, without asking anything first', async () => {
    const host = installHost()
    renderRecordPage()

    await userEvent.click(await screen.findByRole('button', { name: '结束并保存' }))

    // The old flow opened a dialog here and sent nothing until it was answered.
    expect(host.asked('meeting_stop')).toHaveLength(1)
    expect((host.asked('meeting_stop')[0].args as { recordingId?: string }).recordingId).toBe(
      'rec-live',
    )
    expect(await screen.findByText('录音已保存')).toBeInTheDocument()
    expect(screen.getByRole('link', { name: '查看转写' })).toHaveAttribute(
      'href',
      `/meetings/${MEETING_ID}`,
    )
    // Nothing optional ran on its own: no rename, and no notes.
    expect(host.asked('meeting_rename')).toHaveLength(0)
    expect(host.asked('meeting_set_summary_requested')).toHaveLength(0)
  })

  it('says it is ending, and a second press sends nothing more', async () => {
    const stop = deferred<Meeting>()
    const host = installHost({ stop: () => stop.promise })
    renderRecordPage()

    const button = await screen.findByRole('button', { name: '结束并保存' })
    await userEvent.click(button)

    // The same button is the progress report: one press, then it is not
    // pressable until the host has answered.
    const busy = await screen.findByRole('button', { name: '正在结束…' })
    expect(busy).toBeDisabled()
    expect(busy).toHaveAttribute('aria-busy', 'true')
    await userEvent.click(busy)
    expect(host.asked('meeting_stop')).toHaveLength(1)

    stop.resolve(meeting())
    expect(await screen.findByText('录音已保存')).toBeInTheDocument()
    expect(host.asked('meeting_stop')).toHaveLength(1)
  })

  it('keeps the controls usable when the host hands nothing back', async () => {
    const host = installHost({ stop: () => null })
    renderRecordPage()

    await userEvent.click(await screen.findByRole('button', { name: '结束并保存' }))

    // No meeting came back, so nothing was saved — and the recorder is still
    // running, which the page has to say rather than claim a save.
    expect(
      await screen.findByText(/^结束没有成功，录音没有保存。\s*录音仍在进行。$/),
    ).toBeInTheDocument()
    expect(screen.queryByText('录音已保存')).not.toBeInTheDocument()
    const again = screen.getByRole('button', { name: '结束并保存' })
    expect(again).toBeEnabled()
    await userEvent.click(again)
    expect(host.asked('meeting_stop')).toHaveLength(2)
  })

  it('reports a rejected stop and leaves the recording to be ended again', async () => {
    installHost({
      stop: () => {
        throw { code: 'storage_unavailable', message: 'storage_unavailable' }
      },
    })
    renderRecordPage()

    await userEvent.click(await screen.findByRole('button', { name: '结束并保存' }))

    expect(
      await screen.findByText(
        /^结束没有成功，录音没有保存：存储不可用，请检查数据目录。\s*录音仍在进行。$/,
      ),
    ).toBeInTheDocument()
    expect(screen.getByRole('button', { name: '结束并保存' })).toBeEnabled()
    expect(screen.queryByText('录音已保存')).not.toBeInTheDocument()
  })
})

describe('what is left after a save', () => {
  it('reports a failed rename on its own, and a retry repeats only that', async () => {
    let renames = 0
    const host = installHost({
      rename: (args) => {
        renames += 1
        if (renames === 1) throw { code: 'meeting_not_found', message: 'meeting_not_found' }
        return meeting({ title: String(args?.title ?? '') })
      },
    })
    renderRecordPage()

    await userEvent.click(await screen.findByRole('button', { name: '结束并保存' }))
    await screen.findByText('录音已保存')

    await userEvent.type(screen.getByLabelText('会议名称'), '产品周会')
    await userEvent.click(screen.getByRole('button', { name: '保存名称' }))

    expect(await screen.findByText('名称没有保存：找不到这个会议。')).toBeInTheDocument()
    expect(screen.queryByText('名称已保存。')).not.toBeInTheDocument()

    // The notes are a different job: asking for them must not touch the name,
    // and retrying the name must not ask for the notes twice.
    await userEvent.click(screen.getByRole('button', { name: '生成纪要' }))
    expect(
      await screen.findByText('纪要请求已受理，转写完成后自动整理。'),
    ).toBeInTheDocument()
    expect(host.asked('meeting_set_summary_requested')).toHaveLength(1)

    await userEvent.click(screen.getByRole('button', { name: '保存名称' }))
    expect(await screen.findByText('名称已保存。')).toBeInTheDocument()
    expect(host.asked('meeting_rename')).toHaveLength(2)
    expect(host.asked('meeting_set_summary_requested')).toHaveLength(1)
    expect((host.asked('meeting_rename')[1].args as { title?: string }).title).toBe('产品周会')
  })

  it('reports a failed notes request on its own, and a retry repeats only that', async () => {
    let requests = 0
    const host = installHost({
      requestNotes: () => {
        requests += 1
        if (requests === 1) throw { code: 'job_busy', message: 'job_busy' }
        return true
      },
    })
    renderRecordPage()

    await userEvent.click(await screen.findByRole('button', { name: '结束并保存' }))
    await screen.findByText('录音已保存')

    await userEvent.click(screen.getByRole('button', { name: '生成纪要' }))
    expect(
      await screen.findByText('纪要请求没有提交成功：已有转写任务在进行。'),
    ).toBeInTheDocument()
    expect(screen.queryByText('纪要请求已受理，转写完成后自动整理。')).not.toBeInTheDocument()

    await userEvent.click(screen.getByRole('button', { name: '重试纪要请求' }))
    expect(
      await screen.findByText('纪要请求已受理，转写完成后自动整理。'),
    ).toBeInTheDocument()
    expect(screen.queryByText(/纪要请求没有提交成功/)).not.toBeInTheDocument()
    expect(host.asked('meeting_set_summary_requested')).toHaveLength(2)
    // The retry repeated the notes request and nothing else.
    expect(host.asked('meeting_rename')).toHaveLength(0)
    expect(host.asked('meeting_stop')).toHaveLength(1)
  })

  it('asks for the notes only after the file is sealed, even when the transcript beat the click', async () => {
    // A very short recording: the final transcript is published before the
    // reader has chosen anything.
    const spoken = meeting({ activeTranscriptVersion: 1, durationMs: 1_200 })
    const host = installHost({
      stop: () => spoken,
      detail: () => ({ meeting: spoken, activeJob: null, transcriptVersions: [] }),
    })
    renderRecordPage()

    // The transcript is already on the card while the recording is live.
    await screen.findByText('短短一句')
    await userEvent.click(screen.getByRole('button', { name: '结束并保存' }))
    expect(await screen.findByText('录音已保存')).toBeInTheDocument()
    // Nothing asked for the notes on the way out.
    expect(host.asked('meeting_set_summary_requested')).toHaveLength(0)

    await userEvent.click(screen.getByRole('button', { name: '生成纪要' }))
    expect(
      await screen.findByText('纪要请求已受理，转写完成后自动整理。'),
    ).toBeInTheDocument()
    const order = host.calls.map((call) => call.command)
    expect(order.filter((command) => command === 'meeting_set_summary_requested')).toHaveLength(1)
    expect(order.indexOf('meeting_stop')).toBeLessThan(
      order.indexOf('meeting_set_summary_requested'),
    )
  })

  it('does not ask again when the notes were already written', async () => {
    // The shortest recordings can produce notes before anyone gets to choose:
    // a file on disk wins over a second request.
    const host = installHost({
      stop: () => meeting({ activeTranscriptVersion: 1 }),
      artifacts: () => [
        { name: 'notes.html', path: 'D:/anvil/notes.html', kind: 'html', bytes: 2_048 },
      ],
    })
    renderRecordPage()

    await userEvent.click(await screen.findByRole('button', { name: '结束并保存' }))

    expect(await screen.findByText('这场会议已有纪要文件。')).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: '生成纪要' })).not.toBeInTheDocument()
    expect(host.asked('meeting_set_summary_requested')).toHaveLength(0)
  })

  it('lets the notes be chosen while the meeting runs, and honours it at the end', async () => {
    let requested = false
    const host = installHost({
      requestNotes: () => {
        requested = true
        return true
      },
      requested: () => requested,
    })
    renderRecordPage()

    const toggle = await screen.findByRole('switch', { name: '结束后生成纪要' })
    expect(toggle).toHaveAttribute('aria-checked', 'false')
    await userEvent.click(toggle)
    expect(toggle).toHaveAttribute('aria-checked', 'true')
    // Kept on the host, per meeting, so a stop from anywhere sees it.
    expect(host.asked('meeting_set_summary_requested')).toEqual([
      { command: 'meeting_set_summary_requested', args: { meetingId: MEETING_ID, requested: true } },
    ])

    await userEvent.click(screen.getByRole('button', { name: '结束并保存' }))
    expect(await screen.findByText('录音已保存')).toBeInTheDocument()
    // Already promised while recording: the save does not ask a second time.
    expect(
      await screen.findByText('纪要请求已受理，转写完成后自动整理。'),
    ).toBeInTheDocument()
    expect(host.asked('meeting_set_summary_requested')).toHaveLength(1)
  })
})

describe('ending from the floating control', () => {
  it('shares the ending state and keeps the meeting reachable afterwards', async () => {
    const stop = deferred<Meeting>()
    const host = installHost({ stop: () => stop.promise })
    renderDock()

    const dock = await screen.findByRole('region', { name: '录音控制' })
    await userEvent.click(within(dock).getByRole('button', { name: '结束' }))

    const busy = await within(dock).findByRole('button', { name: '正在结束…' })
    expect(busy).toBeDisabled()
    expect(host.asked('meeting_stop')).toHaveLength(1)

    stop.resolve(meeting())
    // The recording is over, so the live controls are gone — the confirmation
    // and the way back stay.
    expect(await screen.findByText('录音已保存')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: '查看转写' })).toBeInTheDocument()
    expect(screen.queryByRole('region', { name: '录音控制' })).not.toBeInTheDocument()
    expect(host.asked('meeting_stop')).toHaveLength(1)
  })

  it('says the recording is still running when the host hands nothing back', async () => {
    installHost({ stop: () => null })
    renderDock()

    const dock = await screen.findByRole('region', { name: '录音控制' })
    await userEvent.click(within(dock).getByRole('button', { name: '结束' }))

    expect(await within(dock).findByText('录音仍在进行。')).toBeInTheDocument()
    expect(within(dock).getByRole('button', { name: '结束' })).toBeEnabled()
    expect(screen.queryByText('录音已保存')).not.toBeInTheDocument()
  })
})
