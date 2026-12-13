import { cleanup, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, describe, expect, it } from 'vitest'
import type { TauriInternals } from '../../../host/tauri'
import type { Meeting, RecordingSnapshot } from '../../../meetings/client'
import {
  RecordingProvider,
  shouldApplySnapshot,
  useRecording,
} from '../../../meetings/RecordingProvider'

function snapshot(overrides: Partial<RecordingSnapshot>): RecordingSnapshot {
  return {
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
    ...overrides,
  }
}

const idle = snapshot({})
const firstRecording = (revision: number) =>
  snapshot({
    recordingId: 'rec-1',
    meetingId: 'mtg-1',
    mode: 'dual',
    state: 'recording',
    activeMs: 61_000,
    revision,
  })
const secondRecording = snapshot({
  recordingId: 'rec-2',
  meetingId: 'mtg-2',
  mode: 'dual',
  state: 'recording',
  activeMs: 500,
  revision: 1,
})

describe('a poll that arrives after the recording ended', () => {
  it('cannot revive a finished run', () => {
    const finished = new Set(['rec-1'])
    const current = { recordingId: '', revision: 0 }
    // This answer left the host before the stop; its revision is higher than
    // anything the idle snapshot carries, but the run is over.
    expect(
      shouldApplySnapshot(
        current,
        { recordingId: 'rec-1', revision: 41, state: 'recording' } as never,
        finished,
      ),
    ).toBe(false)
  })

  it('still accepts a different, live recording', () => {
    const finished = new Set(['rec-1'])
    const current = { recordingId: '', revision: 0 }
    expect(
      shouldApplySnapshot(
        current,
        { recordingId: 'rec-2', revision: 1, state: 'recording' } as never,
        finished,
      ),
    ).toBe(true)
  })
})

describe('recording snapshot ordering', () => {
  it('lets the idle answer replace a recording that ran long', () => {
    // The host resets the revision when the recording is sealed: 0 < 40 must
    // not read as "old data", or the control never leaves "recording".
    expect(shouldApplySnapshot({ recordingId: 'rec-1', revision: 40 }, idle)).toBe(true)
  })

  it('accepts the first snapshot of a new recording even though its revision restarts', () => {
    expect(shouldApplySnapshot({ recordingId: 'rec-1', revision: 40 }, secondRecording)).toBe(true)
  })

  it('drops a snapshot that arrives after a newer one of the same recording', () => {
    const late = snapshot({ recordingId: 'rec-1', state: 'paused', revision: 6 })
    expect(shouldApplySnapshot({ recordingId: 'rec-1', revision: 7 }, late)).toBe(false)
  })

  it('re-applies the same reading, so an idle page can be polled forever', () => {
    const same = snapshot({ recordingId: 'rec-1', state: 'paused', revision: 7 })
    expect(shouldApplySnapshot({ recordingId: 'rec-1', revision: 7 }, same)).toBe(true)
  })
})

function Probe() {
  const recording = useRecording()
  return (
    <div>
      <span data-testid="snapshot">
        {`${recording.snapshot.state}:${recording.snapshot.recordingId}:${recording.snapshot.revision}`}
      </span>
      <button type="button" onClick={() => void recording.reload()}>
        reload
      </button>
    </div>
  )
}

/** A host that answers the snapshot command with whatever is current. */
function installHost(answer: () => RecordingSnapshot) {
  const internals = {
    invoke: async (command: string) =>
      command === 'meeting_recording_snapshot' ? answer() : null,
  }
  ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ =
    internals as unknown as TauriInternals
}

afterEach(() => {
  cleanup()
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
})

describe('the shared recording state', () => {
  it('clears itself when the host reports the recording is over', async () => {
    let answer: RecordingSnapshot = firstRecording(40)
    installHost(() => answer)
    render(
      <RecordingProvider>
        <Probe />
      </RecordingProvider>,
    )

    await waitFor(() =>
      expect(screen.getByTestId('snapshot')).toHaveTextContent('recording:rec-1:40'),
    )

    // The sealed recording comes back as idle with revision 0 — the reading the
    // old revision guard used to drop.
    answer = idle
    await userEvent.click(screen.getByRole('button', { name: 'reload' }))
    await waitFor(() => expect(screen.getByTestId('snapshot')).toHaveTextContent('idle::0'))
  })

  it('takes the next recording even though its revision starts over', async () => {
    let answer: RecordingSnapshot = firstRecording(40)
    installHost(() => answer)
    render(
      <RecordingProvider>
        <Probe />
      </RecordingProvider>,
    )

    await waitFor(() =>
      expect(screen.getByTestId('snapshot')).toHaveTextContent('recording:rec-1:40'),
    )

    answer = secondRecording
    await userEvent.click(screen.getByRole('button', { name: 'reload' }))
    await waitFor(() =>
      expect(screen.getByTestId('snapshot')).toHaveTextContent('recording:rec-2:1'),
    )
  })
})

/** Two stop buttons pressed inside one frame, as a double click would. */
function StopTwiceProbe({ results }: { results: Array<Meeting | null> }) {
  const recording = useRecording()
  return (
    <div>
      <span data-testid="stopping">{recording.stopping ? 'ending' : 'idle'}</span>
      <button
        type="button"
        onClick={() => {
          void recording.stop().then((meeting) => results.push(meeting))
          void recording.stop().then((meeting) => results.push(meeting))
        }}
      >
        stop twice
      </button>
    </div>
  )
}

function installStopHost(sealed: Meeting) {
  const calls: string[] = []
  let live = true
  const internals = {
    invoke: async (command: string) => {
      calls.push(command)
      if (command === 'meeting_recording_snapshot') return live ? firstRecording(40) : idle
      if (command === 'meeting_stop') {
        live = false
        return sealed
      }
      return null
    },
  }
  ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ =
    internals as unknown as TauriInternals
  return calls
}

describe('ending the one shared recording', () => {
  it('sends one stop to the host however many entries press it', async () => {
    const sealed: Meeting = {
      id: 'mtg-1',
      title: '周会',
      source: 'recorded',
      createdAt: '2026-12-13T02:30:00Z',
      updatedAt: '2026-12-13T02:30:00Z',
      durationMs: 61_000,
      audioState: 'ready',
      audioRelPath: 'audio.wav',
      activeTranscriptVersion: 0,
      lastErrorCode: '',
      recordingMode: 'dual',
      inputDevice: '',
      outputDevice: '',
    }
    const calls = installStopHost(sealed)
    const results: Array<Meeting | null> = []
    render(
      <RecordingProvider>
        <StopTwiceProbe results={results} />
      </RecordingProvider>,
    )

    // Wait for the snapshot: without a recording id there is nothing to stop.
    await waitFor(() => expect(calls).toContain('meeting_recording_snapshot'))
    await userEvent.click(screen.getByRole('button', { name: 'stop twice' }))

    await waitFor(() => expect(results).toHaveLength(2))
    // Both callers were handed the same meeting from the same host call.
    expect(results[0]).toBe(sealed)
    expect(results[1]).toBe(sealed)
    expect(calls.filter((command) => command === 'meeting_stop')).toHaveLength(1)
  })
})
