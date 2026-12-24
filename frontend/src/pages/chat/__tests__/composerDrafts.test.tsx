import { act, cleanup, fireEvent, render, renderHook, screen, waitFor } from '@testing-library/react'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { AppRoutes } from '../../../App'
import { sampleChat } from '../sampleData'
import {
  DRAFT_SAVE_DELAY,
  DRAFT_STORE_KEY,
  useComposerDrafts,
  type Attachment,
} from '../useComposerDrafts'

const minimapState = vi.hoisted(() => ({ renders: 0 }))

vi.mock('../ConversationMinimap', () => ({
  ConversationMinimap: () => {
    minimapState.renders += 1
    return null
  },
}))

afterEach(() => {
  cleanup()
  window.localStorage.clear()
  vi.useRealTimers()
})

describe('composer draft buckets', () => {
  it('keeps text and attachments isolated per conversation key', () => {
    window.localStorage.clear()
    const chip: Attachment = {
      id: 'picked:D:/spec.txt',
      name: 'spec.txt',
      kind: 'file',
      path: 'D:/spec.txt',
      alias: '[文件1]',
    }
    const { result, rerender } = renderHook(
      ({ draftKey }) => useComposerDrafts({ draftKey, sample: false }),
      { initialProps: { draftKey: 's-a' } },
    )

    act(() => {
      result.current.setText('甲对话的草稿 [文件1]')
      result.current.setAttachments([chip])
    })
    rerender({ draftKey: 's-b' })
    expect(result.current.text).toBe('')
    expect(result.current.attachments).toEqual([])

    act(() => result.current.setText('乙对话的草稿'))
    rerender({ draftKey: 's-a' })
    expect(result.current.text).toBe('甲对话的草稿 [文件1]')
    expect(result.current.attachments).toEqual([chip])
  })

  it('restores a persisted draft after remount', () => {
    const chip: Attachment = { id: 'f1', name: 'notes.md', kind: 'file', alias: '[文件1]' }
    window.localStorage.setItem(
      DRAFT_STORE_KEY,
      JSON.stringify({ 's-a': { text: '上次的草稿 [文件1]', attachments: [chip] } }),
    )
    const { result } = renderHook(
      ({ draftKey }) => useComposerDrafts({ draftKey, sample: false }),
      { initialProps: { draftKey: 's-a' } },
    )
    expect(result.current.text).toBe('上次的草稿 [文件1]')
    expect(result.current.attachments).toEqual([chip])
  })

  it('cleans control characters from typed, programmatic and restored drafts', () => {
    window.localStorage.setItem(
      DRAFT_STORE_KEY,
      JSON.stringify({ 's-a': { text: '旧\u001d\u001d草稿\n保留\t和😀', attachments: [] } }),
    )
    const { result } = renderHook(
      ({ draftKey }) => useComposerDrafts({ draftKey, sample: false }),
      { initialProps: { draftKey: 's-a' } },
    )
    expect(result.current.text).toBe('旧草稿\n保留\t和😀')

    act(() => result.current.setText('新\u001d\u001d草稿'))
    expect(result.current.text).toBe('新草稿')
    act(() => {
      result.current.setText((current) => `${current}\u0007`)
    })
    expect(result.current.text).toBe('新草稿')
  })

  it('writes once after the debounce instead of on every keystroke', () => {
    vi.useFakeTimers()
    window.localStorage.clear()
    const { result } = renderHook(
      ({ draftKey }) => useComposerDrafts({ draftKey, sample: false }),
      { initialProps: { draftKey: 's-a' } },
    )
    act(() => result.current.setText('a'))
    expect(window.localStorage.getItem(DRAFT_STORE_KEY)).toBeNull()
    act(() => result.current.setText('ab'))
    act(() => vi.advanceTimersByTime(DRAFT_SAVE_DELAY - 1))
    expect(window.localStorage.getItem(DRAFT_STORE_KEY)).toBeNull()
    act(() => vi.advanceTimersByTime(1))
    expect(JSON.parse(window.localStorage.getItem(DRAFT_STORE_KEY) ?? '{}')).toEqual({
      's-a': { text: 'ab', attachments: [] },
    })
  })

  it('flushes pending edits when switching conversations, hiding the page or unmounting', () => {
    vi.useFakeTimers()
    window.localStorage.clear()
    const { result, rerender, unmount } = renderHook(
      ({ draftKey }) => useComposerDrafts({ draftKey, sample: false }),
      { initialProps: { draftKey: 's-a' } },
    )
    act(() => result.current.setText('a'))
    rerender({ draftKey: 's-b' })
    // Switching keys flushes the old bucket without waiting for the timer.
    expect(JSON.parse(window.localStorage.getItem(DRAFT_STORE_KEY) ?? '{}')['s-a'].text).toBe('a')

    act(() => result.current.setText('b'))
    act(() => {
      window.dispatchEvent(new Event('pagehide'))
    })
    expect(JSON.parse(window.localStorage.getItem(DRAFT_STORE_KEY) ?? '{}')['s-b'].text).toBe('b')

    act(() => result.current.setText('c'))
    unmount()
    expect(JSON.parse(window.localStorage.getItem(DRAFT_STORE_KEY) ?? '{}')['s-b'].text).toBe('c')
  })

  it('does not persist the sample draft', () => {
    vi.useFakeTimers()
    window.localStorage.clear()
    const { result, unmount } = renderHook(
      ({ draftKey }) => useComposerDrafts({ draftKey, sample: true }),
      { initialProps: { draftKey: '__sample__' } },
    )
    act(() => result.current.setText('sample edit'))
    act(() => vi.advanceTimersByTime(DRAFT_SAVE_DELAY * 2))
    unmount()
    expect(window.localStorage.getItem(DRAFT_STORE_KEY)).toBeNull()
  })
})

describe('typing stays inside the composer', () => {
  it('does not re-render the transcript/minimap tree on a keystroke or drawer toggle', async () => {
    minimapState.renders = 0
    window.localStorage.clear()
    render(
      <MemoryRouter initialEntries={['/?sample=chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    const composer = await screen.findByTestId('chat-composer')
    await waitFor(() => expect(composer).not.toBeDisabled())
    const baseline = minimapState.renders
    expect(baseline).toBeGreaterThan(0)

    fireEvent.change(composer, { target: { value: `${sampleChat.composerDraft}啊` } })
    expect((composer as HTMLTextAreaElement).value).toBe(`${sampleChat.composerDraft}啊`)
    expect(minimapState.renders).toBe(baseline)

    fireEvent.click(screen.getByTestId('chat-composer-plus'))
    expect(screen.getByTestId('chat-attachment-drawer')).toBeInTheDocument()
    expect(minimapState.renders).toBe(baseline)

    fireEvent.change(composer, { target: { value: '@' } })
    expect(screen.getByRole('listbox')).toBeInTheDocument()
    expect(minimapState.renders).toBe(baseline)
  })

  it('removes injected U+001D from the field and keeps the caret beside the edit', async () => {
    window.localStorage.clear()
    render(
      <MemoryRouter initialEntries={['/?sample=chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    const composer = await screen.findByTestId('chat-composer') as HTMLTextAreaElement
    await waitFor(() => expect(composer).not.toBeDisabled())
    composer.focus()
    fireEvent.change(composer, {
      target: { value: 'ab\u001d\u001dcd', selectionStart: 4, selectionEnd: 4 },
    })
    expect(composer.value).toBe('abcd')
    expect(composer.selectionStart).toBe(2)
    expect(composer.selectionEnd).toBe(2)
    expect(composer.value).not.toContain('\u001d')

    // Ordinary typing must not pull focus/selection through the sanitize path.
    fireEvent.change(composer, {
      target: { value: 'abcd!', selectionStart: 3, selectionEnd: 3 },
    })
    expect(composer.value).toBe('abcd!')
  })

  it('clicking a blank part of the composer focuses the field, not the page', async () => {
    window.localStorage.clear()
    render(
      <MemoryRouter initialEntries={['/?sample=chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    const composer = await screen.findByTestId('chat-composer')
    await waitFor(() => expect(composer).not.toBeDisabled())
    const form = screen.getByTestId('chat-composer-form')
    fireEvent.mouseDown(form, { button: 0 })
    expect(document.activeElement).toBe(composer)
  })
})
