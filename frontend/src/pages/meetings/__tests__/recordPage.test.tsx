import { act, cleanup, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { AppRoutes } from '../../../App'
import type { TauriInternals } from '../../../host/tauri'
import type { Meeting, RecordingSnapshot } from '../../../meetings/client'
import { SIGNAL_QUIET, signalOf, signalScale } from '../RecordPage'

interface Call {
  command: string
  args: Record<string, unknown> | undefined
}

const MEETING_ID = 'mtg-0000000000001-0000'

const meeting: Meeting = {
  id: MEETING_ID,
  title: '新会议 14:20',
  source: 'recorded',
  createdAt: '2026-12-09T02:00:00Z',
  updatedAt: '2026-12-09T02:30:00Z',
  durationMs: 1_800_000,
  audioState: 'ready',
  audioRelPath: 'audio.wav',
  activeTranscriptVersion: 0,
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
  revision: 0,
}

const recording: RecordingSnapshot = {
  ...idle,
  recordingId: 'rec-1',
  meetingId: MEETING_ID,
  mode: 'dual',
  state: 'recording',
  activeMs: 42_000,
  revision: 9,
}

const devices = [
  { id: 'in-1', name: '内置麦克风', kind: 'input', isDefault: true },
  { id: 'in-2', name: 'USB 麦克风', kind: 'input', isDefault: false },
  { id: 'out-1', name: '扬声器', kind: 'output', isDefault: true },
]

interface HostOptions {
  /** What the recorder reports to begin with. */
  recording?: RecordingSnapshot
  levels?: () => Promise<{ micLevel: number; systemLevel: number }>
  canCaptureSystem?: boolean
  /** `fail` rejects with a storage code, as a host that cannot write would. */
  rename?: 'ok' | 'fail'
  summary?: 'ok' | 'fail'
  /** A stop that holds until the test releases it. */
  slowStop?: boolean
}

interface Host {
  calls: Call[]
  /** What the recorder reports from now on, as the host would after a poll. */
  set: (snapshot: RecordingSnapshot) => void
  /** Let a held `meeting_stop` answer. */
  releaseStop: () => void
}

/**
 * The recorder's host: the snapshot the whole app polls, the levels the card
 * meters, and the commands an ending can take.
 */
function installHost(options: HostOptions = {}): Host {
  const calls: Call[] = []
  let current: RecordingSnapshot = options.recording ?? idle
  let release: (() => void) | null = null
  const internals = {
    invoke: async (command: string, args?: Record<string, unknown>) => {
      calls.push({ command, args })
      switch (command) {
        case 'meeting_capabilities':
          return {
            platform: 'windows',
            canCaptureSystem: options.canCaptureSystem ?? true,
            canCaptureMicrophone: true,
            canTranscribe: true,
          }
        case 'meeting_devices':
          return devices
        case 'meeting_language':
          return { setting: 'system', effective: 'zh', system: 'zh-CN' }
        case 'meeting_recording_snapshot':
          return current
        case 'meeting_levels':
          return options.levels ? await options.levels() : { micLevel: 0, systemLevel: 0 }
        case 'meeting_live_transcript':
          return { lines: [], coveredMs: 0, lagging: false }
        case 'meeting_overlay':
          return { pinned: false, recordingId: '', state: 'idle' }
        case 'meeting_start':
        case 'meeting_pause':
        case 'meeting_resume':
          return current
        case 'meeting_stop': {
          // Sealed: the host answers `idle` from then on, still naming the meeting.
          const sealed = { ...current, state: 'idle', recordingId: '', revision: current.revision + 1 }
          if (options.slowStop) {
            await new Promise<void>((resolve) => {
              release = () => {
                current = sealed
                resolve()
              }
            })
            return meeting
          }
          current = sealed
          return meeting
        }
        case 'meeting_rename':
          if (options.rename === 'fail') {
            throw { code: 'storage_unavailable', message: 'storage_unavailable' }
          }
          return { ...meeting, title: String(args?.title ?? meeting.title) }
        case 'meeting_set_summary_requested':
          if (options.summary === 'fail') {
            throw { code: 'storage_unavailable', message: 'storage_unavailable' }
          }
          return true
        case 'meeting_detail':
          return { meeting, activeJob: null, transcriptVersions: [] }
        case 'meeting_transcript':
          throw new Error('no transcript yet')
        default:
          return null
      }
    },
  }
  ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ =
    internals as unknown as TauriInternals
  return {
    calls,
    set: (snapshot) => {
      current = snapshot
    },
    releaseStop: () => release?.(),
  }
}

function renderAt(path: string) {
  return render(
    <MemoryRouter initialEntries={[path]}>
      <AppRoutes />
    </MemoryRouter>,
  )
}

const of = (calls: Call[], command: string) => calls.filter((call) => call.command === command)

/** One channel's meter, and the reading it was painted with. */
const meter = (container: HTMLElement, channel: 'mic' | 'system') =>
  container.querySelector(`[data-channel="${channel}"]`) as HTMLElement | null

const levelOf = (container: HTMLElement, channel: 'mic' | 'system') => {
  const bar = meter(container, channel)?.querySelector('i')
  return Number(bar?.style.getPropertyValue('--level') ?? 'NaN')
}

afterEach(() => {
  cleanup()
  window.localStorage.clear()
  document.documentElement.lang = 'zh-CN'
  vi.useRealTimers()
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
})

describe('the level scale', () => {
  it('puts a working microphone in the middle of the bar, not at zero', () => {
    // The measurement this card was written from: a real authorised take through
    // the machine microphone, on which the old ring barely moved.
    const measured = 0.0385
    expect(signalScale(measured)).toBeGreaterThan(0.3)
    expect(signalScale(measured)).toBeLessThan(0.7)
    // Louder is more, quieter is less, and nothing produces a bar past its end.
    expect(signalScale(0.08)).toBeGreaterThan(signalScale(measured))
    expect(signalScale(0.001)).toBeLessThan(signalScale(measured))
    expect(signalScale(1)).toBe(1)
    expect(signalScale(0)).toBe(0)
    expect(signalScale(null)).toBe(0)
  })

  it('does not read a missing reading as silence', () => {
    expect(signalOf(null)).toBe('none')
    expect(signalOf(0)).toBe('quiet')
    expect(signalOf(SIGNAL_QUIET / 2)).toBe('quiet')
    expect(signalOf(0.0385)).toBe('live')
  })
})

describe('the two sources of a dual recording', () => {
  it('draws one bar per channel from the same reading', async () => {
    let levels = { micLevel: 0.0385, systemLevel: 0 }
    installHost({ recording, levels: async () => levels })
    const { container } = renderAt('/meetings')

    await screen.findByTestId('mtg-meters')
    // The words follow the first reading, which lands one poll after the card.
    await waitFor(() => expect(meter(container, 'mic')?.dataset.signal).toBe('live'))
    // The voice is audible and the far end is silent — the pair the old single
    // mixed meter could not tell apart.
    expect(meter(container, 'system')?.dataset.signal).toBe('quiet')
    expect(meter(container, 'mic')).toHaveTextContent('有声')
    expect(meter(container, 'system')).toHaveTextContent('安静')
    await waitFor(() => expect(levelOf(container, 'mic')).toBeGreaterThan(0.3))
    expect(levelOf(container, 'system')).toBe(0)

    // Swap the sources: each bar follows its own channel, so the pair cannot be
    // one value shown twice.
    levels = { micLevel: 0, systemLevel: 0.12 }
    await waitFor(() => expect(levelOf(container, 'system')).toBeGreaterThan(levelOf(container, 'mic')))
    expect(levelOf(container, 'mic')).toBe(0)
    expect(meter(container, 'system')?.dataset.signal).toBe('live')
    expect(meter(container, 'mic')?.dataset.signal).toBe('quiet')
  })

  it('says so when a reading never arrives, instead of claiming quiet', async () => {
    installHost({
      recording,
      levels: async () => {
        throw { code: 'device_unavailable', message: 'device_unavailable' }
      },
    })
    const { container } = renderAt('/meetings')

    await screen.findByTestId('mtg-meters')
    await waitFor(() => expect(meter(container, 'mic')?.dataset.signal).toBe('none'))
    expect(meter(container, 'system')?.dataset.signal).toBe('none')
    expect(meter(container, 'mic')).toHaveTextContent('无读数')
    expect(meter(container, 'mic')).not.toHaveTextContent('安静')
  })

  it('has no second source to show for a microphone-only recording', async () => {
    installHost({ recording: { ...recording, mode: 'mic' }, levels: async () => ({ micLevel: 0.05, systemLevel: 0.05 }) })
    const { container } = renderAt('/meetings')

    await screen.findByRole('button', { name: '音频设置' })
    // Give the sampler time to have run: this is an absence with a reason.
    await act(async () => {
      await new Promise((resolve) => window.setTimeout(resolve, 120))
    })
    expect(container.querySelector('.mtg-meters')).toBeNull()

    // The same on a platform that cannot capture the system at all.
    cleanup()
    installHost({ recording, canCaptureSystem: false })
    const second = renderAt('/meetings')
    await screen.findByRole('button', { name: '音频设置' })
    await waitFor(() => expect(second.container.querySelector('.mtg-meters')).toBeNull())
  })

  it('takes one reading per interval, not one per meter', async () => {
    vi.useFakeTimers()
    const host = installHost({ recording, levels: async () => ({ micLevel: 0.05, systemLevel: 0.05 }) })
    renderAt('/meetings')

    // Four intervals of the sampler; the card reads the recorder once per tick
    // however many channels it draws.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(160)
    })
    const asked = of(host.calls, 'meeting_levels').length
    expect(asked).toBeGreaterThan(0)
    expect(asked).toBeLessThanOrEqual(5)
  })

  it('clears the bars when the recording pauses', async () => {
    const host = installHost({ recording, levels: async () => ({ micLevel: 0.05, systemLevel: 0.02 }) })
    const { container } = renderAt('/meetings')

    await screen.findByTestId('mtg-meters')
    await waitFor(() => expect(levelOf(container, 'mic')).toBeGreaterThan(0))

    // The host pauses; the level belongs to a capture that is not running.
    host.set({ ...recording, state: 'paused', revision: 10 })
    await waitFor(() => expect(container.querySelector('.mtg-meters')).toBeNull(), { timeout: 3000 })
    // Nothing asked the host to pause: this is the page following the recorder.
    expect(of(host.calls, 'meeting_pause')).toHaveLength(0)
  })
})

describe('the card before a recording starts', () => {
  it('says one thing, not three', async () => {
    installHost()
    renderAt('/meetings')

    // The one explanation that tells the reader what to do.
    expect(await screen.findByText('等待会议开始')).toBeInTheDocument()
    expect(screen.getByText('点下面的按钮开始录制，录音和转写都留在本机。')).toBeInTheDocument()
    // The status chip, the zero clock and the duplicate "nothing yet" line said
    // the same nothing twice more.
    expect(screen.queryByText('待开始')).toBeNull()
    expect(screen.queryByText('00:00')).toBeNull()
    expect(screen.queryByText('转写内容将在这里逐段出现。')).toBeNull()
  })

  it('carries the gear and the circle, and nothing else on standby', async () => {
    installHost()
    const { container } = renderAt('/meetings')

    const start = await screen.findByRole('button', { name: '开始录制' })
    // Standby is two controls: the one that starts, and the gear beside it. The
    // summary that used to spell out the mode and the microphone is gone, and so
    // is the word under the circle — neither said anything the panel does not.
    expect(container.querySelector('.mtg-orb-capture')).toBeNull()
    expect(screen.queryByRole('button', { name: '录音模式与设备' })).toBeNull()
    // The console itself: the shell's sidebar carries a "开始" of its own, so the
    // absence is asserted where the word used to be.
    const console_ = container.querySelector('.mtg-stage') as HTMLElement
    expect(within(console_).queryByText('开始')).toBeNull()
    expect(start).not.toHaveTextContent('开始')

    // The gear is the one way in, and it is in the keyboard path.
    const gear = screen.getByRole('button', { name: '音频设置' })
    expect(gear).toHaveAccessibleName('音频设置')
    gear.focus()
    expect(gear).toHaveFocus()
    expect(gear).toHaveAttribute('aria-expanded', 'false')

    await userEvent.click(gear)
    expect(gear).toHaveAttribute('aria-expanded', 'true')
    // The panel behind it still holds both choices the summary used to name.
    expect(await screen.findByRole('group', { name: '录音模式' })).toBeInTheDocument()
    expect(screen.getByRole('button', { name: '麦克风＋系统声音' })).toBeInTheDocument()
    expect(screen.getByRole('combobox', { name: '输入设备' })).toBeInTheDocument()
    expect(screen.getByRole('combobox', { name: '输出设备' })).toBeInTheDocument()
    // Nothing on the page is duplicated beside the console.
    expect(container.querySelector('.mtg-orb-capture')).toBeNull()
  })
})

describe('ending a recording', () => {
  it('asks in the real state and names both endings', async () => {
    const host = installHost({ recording })
    renderAt('/meetings')

    await userEvent.click(await screen.findByRole('button', { name: '结束录制' }))
    const dialog = await screen.findByRole('dialog')
    expect(dialog).toHaveTextContent('仍在录制')
    expect(within(dialog).getByRole('button', { name: '结束并保存' })).toBeInTheDocument()
    expect(within(dialog).getByRole('button', { name: '结束并生成纪要' })).toBeInTheDocument()
    // The name is what the dialog is for, and nothing has been stopped yet:
    // the question comes before the stop, in that order.
    expect(within(dialog).getByLabelText('会议名称')).toHaveFocus()
    expect(of(host.calls, 'meeting_stop')).toHaveLength(0)
  })

  it('gives the stop control a name the dialog does not already use', async () => {
    const host = installHost({ recording })
    renderAt('/meetings')

    // Exactly one button on the page answers to "结束并保存" — the dialog's
    // answer — so it cannot be on screen before the dialog opens. The stop
    // control used to carry that name too, which left two identical targets in
    // the accessibility tree while only one of them saved anything.
    expect(await screen.findByRole('button', { name: '结束录制' })).toBeInTheDocument()
    expect(screen.queryAllByRole('button', { name: '结束并保存' })).toHaveLength(0)

    const stop = screen.getByRole('button', { name: '结束录制' })
    // The accessible name begins with what the reader sees on the button, and
    // the title says what pressing it actually does.
    expect(stop).not.toHaveTextContent('结束…')
    expect(stop.getAttribute('aria-label')?.startsWith('结束')).toBe(true)
    expect(stop).toHaveAttribute('title', '结束后选择保存或生成纪要')

    await userEvent.click(stop)
    const dialog = await screen.findByRole('dialog')
    expect(within(dialog).getAllByRole('button', { name: '结束并保存' })).toHaveLength(1)
    expect(screen.getAllByRole('button', { name: '结束并保存' })).toHaveLength(1)
    // The press asked the question; it did not stop the recording behind it.
    expect(of(host.calls, 'meeting_stop')).toHaveLength(0)
  })

  it('names the verb on each round button', async () => {
    const host = installHost({ recording })
    renderAt('/meetings')

    // The word is inside the button it names, so there is one target per action
    // and the button keeps its centre when the word changes.
    const pause = await screen.findByRole('button', { name: '暂停' })
    expect(pause).not.toHaveTextContent('暂停')
    const stop = screen.getByRole('button', { name: '结束录制' })
    expect(stop).not.toHaveTextContent('结束…')

    host.set({ ...recording, state: 'paused', revision: 10 })
    const resume = await screen.findByRole('button', { name: '继续' }, { timeout: 3000 })
    expect(resume).not.toHaveTextContent('继续')

    cleanup()
    installHost()
    renderAt('/meetings')
    // Standby is the one state that carries no word: the circle alone, because
    // the gear beside it is the only setting the screen holds.
    const start = await screen.findByRole('button', { name: '开始录制' })
    expect(start).not.toHaveTextContent('开始')
  })

  it('keeps a slot for the lagging note so the transcript does not jump', async () => {
    installHost({ recording })
    const { container } = renderAt('/meetings')

    const note = await waitFor(() => {
      const found = container.querySelector('.mtg-live-note')
      if (!found) throw new Error('no note slot')
      return found as HTMLElement
    })
    // Present and empty: the space is reserved before there is anything to say.
    expect(note.dataset.empty).toBe('true')
  })

  it('reads as paused when the recording is paused', async () => {
    installHost({ recording: { ...recording, state: 'paused' } })
    renderAt('/meetings')

    await userEvent.click(await screen.findByRole('button', { name: '结束录制' }))
    expect(await screen.findByRole('dialog')).toHaveTextContent('已暂停')
  })

  it('sends the stop once, however often the question is answered', async () => {
    const host = installHost({ recording, slowStop: true })
    renderAt('/meetings')

    await userEvent.click(await screen.findByRole('button', { name: '结束录制' }))
    const dialog = await screen.findByRole('dialog')

    // Two presses on the same answer before the frame is painted — what a
    // double click on a slow machine looks like to the page. The second must not
    // send a second stop.
    const confirm = within(dialog).getByRole('button', { name: '结束并保存' })
    await act(async () => {
      confirm.dispatchEvent(new MouseEvent('click', { bubbles: true }))
      confirm.dispatchEvent(new MouseEvent('click', { bubbles: true }))
    })
    expect(of(host.calls, 'meeting_stop')).toHaveLength(1)
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull())

    await act(async () => {
      host.releaseStop()
      await Promise.resolve()
    })
  })

  it('saves a blank name as blank instead of a language-specific placeholder', async () => {
    window.localStorage.setItem('anvil.language', 'en-US')
    const host = installHost({ recording })
    renderAt('/meetings')
    await waitFor(() => expect(document.documentElement.lang).toBe('en-US'))

    await userEvent.click(await screen.findByRole('button', { name: 'Stop recording' }))
    const dialog = await screen.findByRole('dialog')
    await userEvent.click(within(dialog).getByRole('button', { name: 'Stop and save' }))

    await waitFor(() => expect(of(host.calls, 'meeting_rename')).toHaveLength(1))
    expect(of(host.calls, 'meeting_rename')[0].args?.title).toBe('')
  })

  it('reports a failed rename without suggesting the audio was lost', async () => {
    installHost({ recording, rename: 'fail' })
    renderAt('/meetings')

    await userEvent.click(await screen.findByRole('button', { name: '结束录制' }))
    const dialog = await screen.findByRole('dialog')
    const name = within(dialog).getByLabelText('会议名称')
    await userEvent.clear(name)
    await userEvent.type(name, '季度复盘')
    await userEvent.click(within(dialog).getByRole('button', { name: '结束并保存' }))

    expect(await screen.findByText('录音已保存，只是改名没有成功。')).toBeInTheDocument()
    // Amber information, not the red failure banner: the recording is on disk.
    expect(screen.queryByRole('alert')).toBeNull()
  })

  it('says which step failed when the notes cannot be queued', async () => {
    const host = installHost({ recording, summary: 'fail' })
    renderAt('/meetings')

    await userEvent.click(await screen.findByRole('button', { name: '结束录制' }))
    const dialog = await screen.findByRole('dialog')
    await userEvent.click(within(dialog).getByRole('button', { name: '结束并生成纪要' }))

    expect(await screen.findByText('录音已保存，但没能安排生成纪要。')).toBeInTheDocument()
    expect(of(host.calls, 'meeting_stop')).toHaveLength(1)
    // The meeting was saved; staying here keeps the reason on screen instead of
    // navigating away from it.
    expect(screen.getByRole('button', { name: '开始录制' })).toBeInTheDocument()
  })
})
