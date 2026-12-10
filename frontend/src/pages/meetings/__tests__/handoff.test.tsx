// "Hand to agent" on a meeting: prepare the transcript, then leave it for the
// chat page.
//
// Two host calls, in a fixed order — the Skill must exist before the prompt
// that asks the agent to follow it. The page itself sends nothing; the only
// thing it does after preparing is move to `/chat` with the flag the chat page
// consumes. The address probe is a separate route on purpose: the real chat
// page would consume the flag before the assertion could read it.

import { cleanup, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter, Route, Routes, useLocation } from 'react-router-dom'
import { afterEach, describe, expect, it } from 'vitest'
import { LanguageProvider } from '../../../i18n/LanguageProvider'
import { RecordingProvider } from '../../../meetings/RecordingProvider'
import { takePendingHandoff } from '../../../meetings/handoff'
import type { TauriInternals } from '../../../host/tauri'
import type { Meeting } from '../../../meetings/client'
import MeetingDetailPage from '../MeetingDetailPage'

const MEETING_ID = 'mtg-0000000000001-0000'
const SNAPSHOT = 'D:/anvil/data/meetings/m1/transcript-v2.md'
const PROMPT = '根据附件中的会议转写，按会议 Skill 整理纪要。'

interface Call {
  command: string
  args: Record<string, unknown> | undefined
}

function meeting(overrides: Partial<Meeting> = {}): Meeting {
  return {
    id: MEETING_ID,
    title: '产品周会',
    source: 'recorded',
    createdAt: '2026-12-09T02:00:00Z',
    updatedAt: '2026-12-09T02:30:00Z',
    durationMs: 1_800_000,
    audioState: 'ready',
    audioRelPath: 'audio.wav',
    activeTranscriptVersion: 2,
    lastErrorCode: '',
    recordingMode: 'dual',
    inputDevice: '',
    outputDevice: '',
    ...overrides,
  }
}

/** A meeting with two transcript versions and a working handoff. */
function installHost(options: { versions?: number[]; active?: number } = {}): Call[] {
  const calls: Call[] = []
  const versions = options.versions ?? [1, 2]
  const active = options.active ?? 2
  const internals = {
    invoke: async (command: string, args?: Record<string, unknown>) => {
      calls.push({ command, args })
      if (command === 'meeting_detail') {
        return {
          meeting: meeting({ activeTranscriptVersion: active }),
          activeJob: null,
          transcriptVersions: versions.map((version) => ({
            meetingId: MEETING_ID,
            version,
            model: 'whisper-small',
            language: 'zh',
            createdAt: '',
          })),
        }
      }
      if (command === 'meeting_transcript') {
        return {
          header: {
            meetingId: MEETING_ID,
            version: Number(args?.version ?? 2),
            model: 'whisper-small',
            language: 'zh',
            createdAt: '',
          },
          segments: [
            { segmentId: 'seg-1', startMs: 0, endMs: 1000, text: '会议开始' },
          ],
          total: 1,
        }
      }
      if (command === 'meeting_install_skill') {
        return { path: 'D:/anvil/pi/skills/anvil-meeting-notes', installed: true }
      }
      if (command === 'meeting_prepare_chat') {
        return {
          path: SNAPSHOT,
          title: '产品周会',
          version: 2,
          language: 'zh',
          durationMs: 1_800_000,
          segments: 1,
          prompt: PROMPT,
        }
      }
      if (command === 'meeting_recording_snapshot') {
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
        }
      }
      return null
    },
  }
  ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ =
    internals as unknown as TauriInternals
  return calls
}

function AddressProbe() {
  const location = useLocation()
  return <span data-testid="where">{`${location.pathname}${location.search}`}</span>
}

function renderDetail() {
  return render(
    <MemoryRouter initialEntries={[`/meetings/${MEETING_ID}`]}>
      <LanguageProvider>
        <RecordingProvider>
          <Routes>
            <Route path="/meetings/:meetingId" element={<MeetingDetailPage />} />
            <Route path="/chat" element={<AddressProbe />} />
          </Routes>
        </RecordingProvider>
      </LanguageProvider>
    </MemoryRouter>,
  )
}

afterEach(() => {
  cleanup()
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
})

describe('handing a transcript to a conversation', () => {
  it('installs the skill, prepares the snapshot, then leaves for the chat', async () => {
    const calls = installHost()
    const user = userEvent.setup()
    renderDetail()

    await screen.findByText('产品周会')
    await user.click(screen.getByRole('button', { name: '交给 Agent' }))

    await waitFor(() => expect(screen.getByTestId('where').textContent).toBe('/chat?meetingHandoff=1'))
    // Skill first: the returned prompt asks the agent to follow it.
    expect(
      calls
        .filter((call) => call.command === 'meeting_install_skill' || call.command === 'meeting_prepare_chat')
        .map((call) => call.command),
    ).toEqual(['meeting_install_skill', 'meeting_prepare_chat'])
    expect(calls.find((call) => call.command === 'meeting_prepare_chat')?.args).toMatchObject({
      meetingId: MEETING_ID,
    })

    // The prepared snapshot is what the chat page will draft from, and it is
    // parked, not sent.
    expect(takePendingHandoff()).toEqual({
      meetingId: MEETING_ID,
      title: '产品周会',
      version: 2,
      path: SNAPSHOT,
      skill: 'anvil-meeting-notes',
      prompt: PROMPT,
    })
  })

  it('hands over the version on screen, not the active one', async () => {
    const calls = installHost()
    const user = userEvent.setup()
    renderDetail()

    await screen.findByText('产品周会')
    await user.selectOptions(screen.getByRole('combobox', { name: '转写版本' }), '1')
    await user.click(screen.getByRole('button', { name: '交给 Agent' }))

    await waitFor(() => expect(screen.getByTestId('where').textContent).toBe('/chat?meetingHandoff=1'))
    expect(calls.find((call) => call.command === 'meeting_prepare_chat')?.args).toMatchObject({
      meetingId: MEETING_ID,
      version: 1,
    })
    takePendingHandoff()
  })

  it('cannot be used before there is a transcript', async () => {
    installHost({ versions: [], active: 0 })
    renderDetail()

    await screen.findByText('产品周会')
    const button = screen.getByRole('button', { name: '交给 Agent' })
    expect(button).toBeDisabled()
    expect(button).toHaveAttribute('title', '先生成转写再交给 Agent')
  })
})
