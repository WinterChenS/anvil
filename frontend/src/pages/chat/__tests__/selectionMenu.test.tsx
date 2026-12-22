import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { AppRoutes } from '../../../App'
import { sampleChat } from '../sampleData'

const SELECTED = sampleChat.messages[0].kind === 'user' ? sampleChat.messages[0].text : ''

function renderSampleChat() {
  return render(
    <MemoryRouter initialEntries={['/?sample=chat']}>
      <AppRoutes />
    </MemoryRouter>,
  )
}

function selectText(node: Node) {
  const range = document.createRange()
  range.selectNodeContents(node)
  const selection = window.getSelection()!
  selection.removeAllRanges()
  selection.addRange(range)
}

beforeEach(() => {
  window.localStorage.clear()
  document.documentElement.lang = 'zh-CN'
})

afterEach(() => {
  cleanup()
  window.getSelection()?.removeAllRanges()
})

describe('selected text context menu in a conversation', () => {
  it('copies the selection from the right-click menu', async () => {
    const writeText = vi.fn(async () => undefined)
    Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true })
    renderSampleChat()
    const bubble = document.querySelector('.chat-bubble') as HTMLElement
    const text = bubble.firstChild as Text
    selectText(text)
    fireEvent.contextMenu(bubble, { clientX: 120, clientY: 180 })
    const menu = await screen.findByTestId('chat-selection-menu')
    expect(menu).toHaveTextContent('复制')
    expect(menu).toHaveTextContent('添加到会话')
    await userEvent.click(screen.getByTestId('chat-selection-copy'))
    await waitFor(() => expect(writeText).toHaveBeenCalledWith(SELECTED))
    expect(screen.queryByTestId('chat-selection-menu')).toBeNull()
  })

  it('adds the selection to the composer at its caret', async () => {
    renderSampleChat()
    const bubble = document.querySelector('.chat-bubble') as HTMLElement
    selectText(bubble.firstChild as Text)
    fireEvent.contextMenu(bubble, { clientX: 120, clientY: 180 })
    await screen.findByTestId('chat-selection-menu')
    await userEvent.click(screen.getByTestId('chat-selection-add'))
    const composer = screen.getByTestId('chat-composer') as HTMLTextAreaElement
    await waitFor(() =>
      expect(composer.value).toBe(sampleChat.composerDraft + SELECTED),
    )
    expect(screen.queryByTestId('chat-selection-menu')).toBeNull()
  })

  it('does not open the selection menu without selected text', async () => {
    renderSampleChat()
    window.getSelection()?.removeAllRanges()
    fireEvent.contextMenu(document.querySelector('.chat-bubble') as HTMLElement)
    expect(screen.queryByTestId('chat-selection-menu')).toBeNull()
  })
})
