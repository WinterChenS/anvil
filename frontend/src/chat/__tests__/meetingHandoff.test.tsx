// Handing a meeting transcript to a conversation.
//
// The meeting page cannot write into the composer: the chat lives on another
// route and may already be holding a draft. The prepared snapshot is parked in
// a one-shot slot, and the chat collects it once. Three properties matter here:
// the draft is what gets produced (never a sent message), a draft the reader
// already wrote is never replaced, and the address flag is consumed so a reload
// cannot insert twice.

import { cleanup, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter, useLocation, useNavigate } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { AppRoutes } from '../../App'
import type { TauriInternals } from '../../host/tauri'
import {
  handoffDraft,
  setPendingHandoff,
  takePendingHandoff,
  type MeetingHandoff,
} from '../../meetings/handoff'

const PROMPT = '根据附件中的会议转写，按会议 Skill 整理纪要。'
const SNAPSHOT = 'D:/anvil/data/meetings/m1/transcript-v1.md'

function handoff(overrides: Partial<MeetingHandoff> = {}): MeetingHandoff {
  return {
    meetingId: 'mtg-0000000000001-0000',
    title: '产品周会',
    version: 1,
    path: SNAPSHOT,
    skill: 'anvil-meeting-notes',
    prompt: PROMPT,
    ...overrides,
  }
}

/** The catalog shape the composer needs to consider itself usable. */
const catalog = {
  agents: [
    {
      id: 'default',
      name: 'Default Agent',
      runtimeId: 'pi',
      modelId: 'auto/gpt-5.6-sol',
      isDefault: true,
      updatedAt: '2026-12-09T00:00:00Z',
    },
  ],
  runtimes: [
    {
      id: 'pi:1',
      runtimeId: 'pi',
      displayName: 'Pi Agent',
      version: '1.5.0',
      installPath: 'C:////pi.CMD',
      installSource: 'path',
      configPath: null,
      status: 'available',
      capabilities: {
        models: 'supported',
        customModels: 'supported',
        skills: 'supported',
        tools: 'supported',
        mcp: 'supported',
        sessions: 'supported',
      },
      health: { checkedAt: '2026-12-09T00:00:00Z', latencyMs: 5, detail: null },
      lastSeen: '2026-12-09T00:00:00Z',
      firstSeen: '2026-12-09T00:00:00Z',
      snapshotState: 'fresh',
      adapterRegistered: true,
    },
  ],
  models: [
    {
      runtimeId: 'pi',
      modelId: 'auto/gpt-5.6-sol',
      displayName: 'Gateway Sol',
      origin: 'custom',
      protocol: 'openai',
      endpoint: 'http://127.0.0.1:3425/v1',
      verified: true,
      verifiedAt: '2026-12-09T00:00:00Z',
      isDefault: true,
      enabled: true,
      updatedAt: '2026-12-09T00:00:00Z',
      hasCredential: true,
    },
  ],
  skills: [],
  tools: [],
  mcp: [],
  syncs: [],
  adapterFailures: [],
  scannedAt: '2026-12-09T00:00:00Z',
}

/** A host with a usable model and no conversations, recording every command. */
function installHost(): string[] {
  const calls: string[] = []
  const internals = {
    invoke: async (command: string) => {
      calls.push(command)
      if (command === 'catalog_snapshot') return catalog
      if (command === 'catalog_refresh') return catalog
      if (command === 'catalog_sync_inventory') return catalog
      if (command === 'session_list') return { sessions: [], total: 0 }
      if (command === 'session_projects') return []
      return null
    },
  }
  ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ =
    internals as unknown as TauriInternals
  return calls
}

/**
 * A router with the address on screen, so a test can see the flag the meeting
 * page arrived with leave the URL. The `go` button enters the same way the
 * meeting page does, without remounting the chat.
 */
function Harness() {
  const location = useLocation()
  const navigate = useNavigate()
  return (
    <>
      <span data-testid="where">{`${location.pathname}${location.search}`}</span>
      <button type="button" onClick={() => navigate('/chat?meetingHandoff=1')}>
        go
      </button>
      <AppRoutes />
    </>
  )
}

function renderAt(entry: string) {
  return render(
    <MemoryRouter initialEntries={[entry]}>
      <Harness />
    </MemoryRouter>,
  )
}

const field = () => screen.getByTestId('chat-composer') as HTMLTextAreaElement

/** Wait until the host's catalog landed and the field accepts a draft. */
async function readyField(): Promise<HTMLTextAreaElement> {
  const composer = field()
  await waitFor(() => expect(composer).toBeEnabled())
  return composer
}

beforeEach(() => {
  window.localStorage.clear()
  document.documentElement.lang = 'zh-CN'
})

afterEach(() => {
  cleanup()
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
})

describe('the pending handoff', () => {
  it('is handed out once and then gone', () => {
    setPendingHandoff(handoff())
    expect(takePendingHandoff()?.path).toBe(SNAPSHOT)
    // A refresh or a second visit must find nothing to insert.
    expect(takePendingHandoff()).toBeNull()
  })

  it('becomes a draft that mentions the skill and attaches the snapshot', () => {
    const draft = handoffDraft(handoff(), { text: '', attachments: [] })
    expect(draft.apply).toBe(true)
    if (!draft.apply) throw new Error('expected a draft')
    expect(draft.text).toBe(`${PROMPT}\n\n@anvil-meeting-notes`)
    expect(draft.attachment).toMatchObject({
      kind: 'file',
      path: SNAPSHOT,
      name: '产品周会.md',
    })
  })

  it('declines rather than replace a draft the reader already wrote', () => {
    expect(handoffDraft(handoff(), { text: '  我自己的草稿 ', attachments: [] })).toEqual({
      apply: false,
    })
    // An attachment is a draft too: inserting next to it would mix two asks.
    expect(
      handoffDraft(handoff(), {
        text: '',
        attachments: [{ id: 'picked:D:/work/a.md', name: 'a.md', kind: 'file' }],
      }),
    ).toEqual({ apply: false })
  })
})

describe('the chat collecting a handoff', () => {
  it('fills the draft and never sends it', async () => {
    const calls = installHost()
    setPendingHandoff(handoff())
    renderAt('/chat?meetingHandoff=1')

    const composer = await readyField()
    await waitFor(() => expect(composer.value).toContain(PROMPT))
    expect(composer.value).toContain('@anvil-meeting-notes')
    // The snapshot travels as a chip, which is how a send would carry it.
    const chips = screen.getByTestId('chat-attachments')
    expect(chips).toHaveTextContent('产品周会.md')
    expect(chips.querySelectorAll('.chat-attachment')).toHaveLength(1)
    // Nothing was sent: the reader still has to press the button.
    expect(calls).not.toContain('session_open')
    expect(calls).not.toContain('session_send')
    // The flag is not kept in the address, so a reload does not insert again.
    await waitFor(() => expect(screen.getByTestId('where').textContent).toBe('/chat'))
  })

  it('keeps a draft that is already there and says the outline is waiting', async () => {
    const calls = installHost()
    const user = userEvent.setup()
    setPendingHandoff(handoff())
    renderAt('/chat')

    const composer = await readyField()
    await user.type(composer, '我自己的草稿')
    await user.click(screen.getByRole('button', { name: 'go' }))

    expect(await screen.findByTestId('chat-notice')).toHaveTextContent(
      '会议稿已就绪，但当前草稿不为空；清空后再次从会议页点「交给 Agent」。',
    )
    expect(composer.value).toBe('我自己的草稿')
    expect(screen.queryByTestId('chat-attachments')).toBeNull()
    expect(calls).not.toContain('session_send')
    await waitFor(() => expect(screen.getByTestId('where').textContent).toBe('/chat'))
  })

  it('consumes the flag even when nothing was parked', async () => {
    const calls = installHost()
    renderAt('/chat?meetingHandoff=1')

    const composer = await readyField()
    await waitFor(() => expect(screen.getByTestId('where').textContent).toBe('/chat'))
    // A plain visit is not an error, and it inserts nothing.
    expect(composer.value).toBe('')
    expect(screen.queryByTestId('chat-notice')).toBeNull()
    expect(screen.queryByRole('alert')).toBeNull()
    expect(calls).not.toContain('session_open')
  })
})
