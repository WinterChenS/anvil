import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { cleanup, render, screen, within } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { LanguageProvider } from '../../../i18n/LanguageProvider'
import type { LanguageEnvironment } from '../../../i18n/language'
import ChatHistoryPanel from '../ChatHistoryPanel'

afterEach(() => cleanup())

const environment: LanguageEnvironment = {
  initialLanguage: () => 'zh-CN',
  storage: { load: async () => undefined, save: async () => undefined },
  apply: () => undefined,
}

function row(id: string, title: string) {
  return {
    id,
    runtimeId: 'pi',
    title,
    status: 'idle' as const,
    nativeId: `native-${id}`,
    model: 'auto/gpt-5',
    projectPath: 'D:\\project',
    pinned: false,
    archived: false,
    messageCount: 2,
    parentId: '',
    branchAt: 0,
    createdAt: '2026-11-13T00:00:00Z',
    updatedAt: '2026-11-13T00:00:00Z',
    preview: '',
  }
}

function renderPanel(
  runningId: string | null,
  runningStatusId: string | null = null,
  activityId: string | null = null,
) {
  const sessions = [row('s-1', '正在写的报告'), row('s-2', '另一段对话')].map((session) =>
    session.id === runningStatusId ? { ...session, status: 'running' as const } : session,
  )
  return render(
    <LanguageProvider environment={environment}>
      <ChatHistoryPanel
        sample={false}
        live={{
          sessions,
          projects: [],
          activeId: 's-1',
          runningId,
          activityId,
          onOpen: vi.fn(),
          onNew: vi.fn(),
          onRename: vi.fn(),
          onPin: vi.fn(),
          onArchive: vi.fn(),
          onDelete: vi.fn(),
          onFork: vi.fn(),
          onCompact: vi.fn(),
        }}
      />
    </LanguageProvider>,
  )
}

describe('history panel running indicator', () => {
  it('spins only the row whose session is generating a reply', () => {
    renderPanel('s-2')
    expect(screen.getByTestId('chat-history-running-s-2')).toBeInTheDocument()
    expect(screen.queryByTestId('chat-history-running-s-1')).toBeNull()
  })

  it('puts the pending spinner in the leading branch slot instead of the meta row', () => {
    renderPanel('s-2')
    const runningRow = document.getElementById('session-s-2')!
    const leading = runningRow.querySelector('.chat-history-branch')!
    const spinner = within(runningRow).getByTestId('chat-history-running-s-2')
    expect(leading.contains(spinner)).toBe(true)
    expect(spinner).toHaveAttribute('role', 'status')
    expect(spinner).toHaveAttribute('aria-label')
    expect(leading).not.toHaveAttribute('aria-hidden')
    // The branch glyph is replaced, not shown alongside the spinner.
    expect(leading.querySelector('svg')).toBeNull()
    // No duplicate spinner in the meta line.
    const meta = runningRow.querySelector('.chat-history-meta')!
    expect(meta.querySelector('.chat-history-spinner')).toBeNull()
    expect(meta).not.toContainElement(spinner)
  })

  it('shows the branch glyph and no spinner on an idle row', () => {
    renderPanel('s-2')
    const idleRow = document.getElementById('session-s-1')!
    const leading = idleRow.querySelector('.chat-history-branch')!
    expect(within(idleRow).queryByTestId(/chat-history-running-/)).toBeNull()
    expect(leading.querySelector('svg')).not.toBeNull()
    expect(leading.querySelector('.chat-history-spinner')).toBeNull()
    expect(leading).toHaveAttribute('aria-hidden', 'true')
    expect(idleRow.querySelector('.chat-history-meta .chat-history-spinner')).toBeNull()
  })

  it('styles the spinner in the leading branch slot, not the meta row', () => {
    const css = readFileSync(resolve(process.cwd(), 'src/pages/chat/chat.css'), 'utf8')
    expect(css).toContain('.chat-history-branch .chat-history-spinner {')
    expect(css).not.toContain('.chat-history-meta i.chat-history-spinner')
    expect(css).toMatch(
      /@media \(prefers-reduced-motion: reduce\) \{[^}]*\.chat-history-branch \.chat-history-spinner/,
    )
  })

  it('shows no spinner when nothing is running', () => {
    renderPanel(null)
    expect(screen.queryByTestId(/chat-history-running-/)).toBeNull()
  })

  it('keeps the spinner on a turn that is running in the ledger after switching away', () => {
    // The reader is on another conversation (runningId is null) but session
    // s-2 still has a run in flight. The ledger is the source of truth, so the
    // spinner must stay on s-2 until the host ends that run.
    renderPanel(null, 's-2')
    expect(screen.getByTestId('chat-history-running-s-2')).toBeInTheDocument()
    expect(screen.queryByTestId('chat-history-running-s-1')).toBeNull()
  })

  it('spins an idle row whose activityId has a running sub-agent or worker', () => {
    // The main turn already ended (status idle, runningId null) but a child
    // agent or worker is still running in s-2.
    renderPanel(null, null, 's-2')
    expect(screen.getByTestId('chat-history-running-s-2')).toBeInTheDocument()
    expect(screen.queryByTestId('chat-history-running-s-1')).toBeNull()
  })

  it('does not spin a row whose activityId does not match', () => {
    renderPanel(null, null, null)
    expect(screen.queryByTestId(/chat-history-running-/)).toBeNull()
  })

  it('keeps runningId active alongside the separate activity hint', () => {
    renderPanel('s-1', null, 's-2')
    expect(screen.getByTestId('chat-history-running-s-1')).toBeInTheDocument()
    expect(screen.getByTestId('chat-history-running-s-2')).toBeInTheDocument()
  })
})
