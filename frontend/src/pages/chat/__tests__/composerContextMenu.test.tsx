import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { AppRoutes } from '../../../App'
import type { TauriInternals } from '../../../host/tauri'

function renderSampleChat() {
  return render(
    <MemoryRouter initialEntries={['/?sample=chat']}>
      <AppRoutes />
    </MemoryRouter>,
  )
}

function installClipboard(options: { readText?: () => Promise<string>; writeText?: (text: string) => Promise<void> } = {}) {
  const readText = vi.fn(options.readText ?? (async () => ''))
  const writeText = vi.fn(options.writeText ?? (async () => undefined))
  Object.defineProperty(navigator, 'clipboard', {
    value: { readText, writeText },
    configurable: true,
  })
  return { readText, writeText }
}

function composerField(): HTMLTextAreaElement {
  return screen.getByTestId('chat-composer') as HTMLTextAreaElement
}

function setComposerValue(value: string) {
  const field = composerField()
  fireEvent.change(field, { target: { value } })
  return field
}

function selectRange(field: HTMLTextAreaElement, start: number, end: number) {
  field.focus()
  field.setSelectionRange(start, end)
}

function openMenu(field: HTMLTextAreaElement = composerField(), x = 120, y = 140) {
  const notPrevented = fireEvent.contextMenu(field, { clientX: x, clientY: y })
  expect(notPrevented).toBe(false)
  return screen.findByTestId('chat-composer-menu')
}

function installTauriHost(invoke: (command: string, args?: Record<string, unknown>) => Promise<unknown>) {
  const mock = vi.fn(invoke)
  Object.defineProperty(window, '__TAURI_INTERNALS__', {
    configurable: true,
    value: { invoke: mock } as unknown as TauriInternals,
  })
  return mock
}

function removeTauriHost() {
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
}

beforeEach(() => {
  removeTauriHost()
  window.localStorage.clear()
  document.documentElement.lang = 'zh-CN'
  installClipboard()
  Object.defineProperty(document, 'execCommand', {
    value: undefined,
    configurable: true,
    writable: true,
  })
})

afterEach(() => {
  cleanup()
  removeTauriHost()
  window.localStorage.clear()
})

describe('composer right-click menu', () => {
  it('opens the custom menu on right-click and prevents the native menu', async () => {
    renderSampleChat()
    const field = composerField()
    const menu = await openMenu(field)
    expect(menu).toHaveAttribute('role', 'menu')
    expect(menu).toHaveTextContent('剪切')
    expect(menu).toHaveTextContent('复制')
    expect(menu).toHaveTextContent('粘贴')
    expect(menu).toHaveTextContent('删除')
    expect(menu).toHaveTextContent('全选')
    expect(screen.queryByTestId('chat-selection-menu')).toBeNull()
  })

  it('disables selection actions without a selection and enables them with one', async () => {
    installClipboard({ readText: async () => '' })
    renderSampleChat()
    const field = setComposerValue('hello world')
    selectRange(field, 2, 2)
    await openMenu(field)
    await waitFor(() => expect(screen.getByTestId('chat-composer-menu-paste')).toBeDisabled())
    expect(screen.getByTestId('chat-composer-menu-cut')).toBeDisabled()
    expect(screen.getByTestId('chat-composer-menu-copy')).toBeDisabled()
    expect(screen.getByTestId('chat-composer-menu-delete')).toBeDisabled()
    expect(screen.getByTestId('chat-composer-menu-select-all')).toBeEnabled()

    fireEvent.keyDown(document, { key: 'Escape' })
    await waitFor(() => expect(screen.queryByTestId('chat-composer-menu')).toBeNull())

    selectRange(field, 0, 5)
    await openMenu(field)
    expect(screen.getByTestId('chat-composer-menu-cut')).toBeEnabled()
    expect(screen.getByTestId('chat-composer-menu-copy')).toBeEnabled()
    expect(screen.getByTestId('chat-composer-menu-delete')).toBeEnabled()
  })

  it('disables select all when the composer is empty', async () => {
    installClipboard({ readText: async () => 'clipboard text' })
    renderSampleChat()
    const field = setComposerValue('')
    await openMenu(field)
    expect(screen.getByTestId('chat-composer-menu-select-all')).toBeDisabled()
    await waitFor(() => expect(screen.getByTestId('chat-composer-menu-paste')).toBeEnabled())
  })

  it('disables paste when the clipboard is empty and enables it when it has text', async () => {
    installClipboard({ readText: async () => '' })
    renderSampleChat()
    const field = setComposerValue('hello')
    await openMenu(field)
    await waitFor(() => expect(screen.getByTestId('chat-composer-menu-paste')).toBeDisabled())
    fireEvent.keyDown(document, { key: 'Escape' })
    await waitFor(() => expect(screen.queryByTestId('chat-composer-menu')).toBeNull())

    installClipboard({ readText: async () => 'world' })
    await openMenu(field)
    await waitFor(() => expect(screen.getByTestId('chat-composer-menu-paste')).toBeEnabled())
  })

  it('pastes clipboard text into the selection and keeps the caret after it', async () => {
    installClipboard({ readText: async () => 'there' })
    renderSampleChat()
    const field = setComposerValue('hello world')
    selectRange(field, 6, 11)
    await openMenu(field)
    await waitFor(() => expect(screen.getByTestId('chat-composer-menu-paste')).toBeEnabled())
    await userEvent.click(screen.getByTestId('chat-composer-menu-paste'))
    await waitFor(() => expect(field.value).toBe('hello there'))
    expect(field.selectionStart).toBe(11)
    expect(field.selectionEnd).toBe(11)
    expect(document.activeElement).toBe(field)
    expect(screen.queryByTestId('chat-composer-menu')).toBeNull()
  })

  it('sanitizes pasted control characters and refreshes mentions', async () => {
    installClipboard({ readText: async () => 'ab\u001dcd' })
    renderSampleChat()
    const field = setComposerValue('')
    await openMenu(field)
    await waitFor(() => expect(screen.getByTestId('chat-composer-menu-paste')).toBeEnabled())
    await userEvent.click(screen.getByTestId('chat-composer-menu-paste'))
    await waitFor(() => expect(field.value).toBe('abcd'))
    expect(field.selectionStart).toBe(4)

    setComposerValue('')
    installClipboard({ readText: async () => '@' })
    await openMenu(field)
    await waitFor(() => expect(screen.getByTestId('chat-composer-menu-paste')).toBeEnabled())
    await userEvent.click(screen.getByTestId('chat-composer-menu-paste'))
    await waitFor(() => expect(field.value).toBe('@'))
    expect(await screen.findByRole('listbox')).toBeInTheDocument()
  })

  it('copies the selected text and restores focus and selection', async () => {
    const { writeText } = installClipboard({ readText: async () => '' })
    renderSampleChat()
    const field = setComposerValue('abcdef')
    selectRange(field, 1, 4)
    await openMenu(field)
    await userEvent.click(screen.getByTestId('chat-composer-menu-copy'))
    await waitFor(() => expect(writeText).toHaveBeenCalledWith('bcd'))
    expect(screen.queryByTestId('chat-composer-menu')).toBeNull()
    expect(document.activeElement).toBe(field)
    expect(field.selectionStart).toBe(1)
    expect(field.selectionEnd).toBe(4)
  })

  it('cuts the selection only after copying succeeds', async () => {
    const { writeText } = installClipboard({ readText: async () => '' })
    renderSampleChat()
    const field = setComposerValue('abcdef')
    selectRange(field, 1, 4)
    await openMenu(field)
    await userEvent.click(screen.getByTestId('chat-composer-menu-cut'))
    await waitFor(() => expect(writeText).toHaveBeenCalledWith('bcd'))
    await waitFor(() => expect(field.value).toBe('aef'))
    expect(field.selectionStart).toBe(1)
    expect(field.selectionEnd).toBe(1)
    expect(document.activeElement).toBe(field)
    expect(screen.queryByTestId('chat-composer-menu')).toBeNull()
  })

  it('does not delete the selection when copying for cut fails', async () => {
    installClipboard({
      readText: async () => '',
      writeText: async () => {
        throw new Error('denied')
      },
    })
    renderSampleChat()
    const field = setComposerValue('abcdef')
    selectRange(field, 1, 4)
    await openMenu(field)
    await userEvent.click(screen.getByTestId('chat-composer-menu-cut'))
    await waitFor(() => expect(screen.queryByTestId('chat-composer-menu')).toBeNull())
    expect(field.value).toBe('abcdef')
    expect(screen.getByTestId('chat-notice')).toHaveTextContent('复制失败')
  })

  it('deletes the selected text and places the caret at the gap', async () => {
    renderSampleChat()
    const field = setComposerValue('abcdef')
    selectRange(field, 1, 4)
    await openMenu(field)
    await userEvent.click(screen.getByTestId('chat-composer-menu-delete'))
    await waitFor(() => expect(field.value).toBe('aef'))
    expect(field.selectionStart).toBe(1)
    expect(field.selectionEnd).toBe(1)
    expect(document.activeElement).toBe(field)
    expect(screen.queryByTestId('chat-composer-menu')).toBeNull()
  })

  it('selects all text and closes the menu', async () => {
    renderSampleChat()
    const field = setComposerValue('abcdef')
    selectRange(field, 2, 2)
    await openMenu(field)
    await userEvent.click(screen.getByTestId('chat-composer-menu-select-all'))
    await waitFor(() => expect(screen.queryByTestId('chat-composer-menu')).toBeNull())
    expect(document.activeElement).toBe(field)
    expect(field.selectionStart).toBe(0)
    expect(field.selectionEnd).toBe(6)
  })

  it('keeps paste clickable when the clipboard read fails and reports a failed fallback', async () => {
    installClipboard({
      readText: async () => {
        throw new Error('denied')
      },
    })
    const execCommand = vi.fn(() => false)
    Object.defineProperty(document, 'execCommand', {
      value: execCommand,
      configurable: true,
      writable: true,
    })
    renderSampleChat()
    const field = setComposerValue('hello')
    await openMenu(field)
    await waitFor(() => expect(screen.getByTestId('chat-composer-menu-paste')).toBeEnabled())
    await userEvent.click(screen.getByTestId('chat-composer-menu-paste'))
    await waitFor(() => expect(screen.queryByTestId('chat-composer-menu')).toBeNull())
    expect(execCommand).toHaveBeenCalledWith('paste')
    expect(screen.getByTestId('chat-notice')).toHaveTextContent('无法读取剪贴板')
    expect(field.value).toBe('hello')
  })

  it('reads clipboard text through the Tauri host and pastes it without touching navigator', async () => {
    const { readText } = installClipboard({
      readText: async () => {
        throw new Error('navigator.clipboard.readText must not be called under Tauri')
      },
    })
    const invoke = installTauriHost(async (command) =>
      command === 'read_clipboard_text' ? '宿主文本' : null,
    )
    renderSampleChat()
    const field = setComposerValue('hello world')
    selectRange(field, 6, 11)
    await openMenu(field)
    await waitFor(() => expect(screen.getByTestId('chat-composer-menu-paste')).toBeEnabled())
    expect(invoke).toHaveBeenCalledWith('read_clipboard_text', undefined)
    expect(readText).not.toHaveBeenCalled()

    await userEvent.click(screen.getByTestId('chat-composer-menu-paste'))
    await waitFor(() => expect(field.value).toBe('hello 宿主文本'))
    expect(field.selectionStart).toBe(10)
    expect(screen.queryByTestId('chat-composer-menu')).toBeNull()
    expect(readText).not.toHaveBeenCalled()
  })

  it('disables paste when the Tauri host reports an empty clipboard', async () => {
    const { readText } = installClipboard({
      readText: async () => {
        throw new Error('navigator.clipboard.readText must not be called under Tauri')
      },
    })
    const invoke = installTauriHost(async (command) => (command === 'read_clipboard_text' ? null : null))
    renderSampleChat()
    const field = setComposerValue('hello')
    await openMenu(field)
    await waitFor(() => expect(screen.getByTestId('chat-composer-menu-paste')).toBeDisabled())
    expect(invoke).toHaveBeenCalledWith('read_clipboard_text', undefined)
    expect(readText).not.toHaveBeenCalled()
  })

  it('reports a Tauri host clipboard failure without execCommand fallback', async () => {
    const { readText } = installClipboard({
      readText: async () => {
        throw new Error('navigator.clipboard.readText must not be called under Tauri')
      },
    })
    const invoke = installTauriHost(async (command) => {
      if (command === 'read_clipboard_text') throw new Error('host clipboard unavailable')
      return null
    })
    const execCommand = vi.fn(() => true)
    Object.defineProperty(document, 'execCommand', {
      value: execCommand,
      configurable: true,
      writable: true,
    })
    renderSampleChat()
    const field = setComposerValue('hello')
    await openMenu(field)
    await waitFor(() => expect(screen.getByTestId('chat-composer-menu-paste')).toBeEnabled())
    await userEvent.click(screen.getByTestId('chat-composer-menu-paste'))
    await waitFor(() => expect(screen.queryByTestId('chat-composer-menu')).toBeNull())
    expect(invoke.mock.calls.filter(([command]) => command === 'read_clipboard_text')).toHaveLength(2)
    expect(execCommand).not.toHaveBeenCalled()
    expect(readText).not.toHaveBeenCalled()
    expect(screen.getByTestId('chat-notice')).toHaveTextContent('无法读取剪贴板')
    expect(field.value).toBe('hello')
  })

  it('closes on Escape and on an outside click', async () => {
    renderSampleChat()
    const field = composerField()
    await openMenu(field)
    fireEvent.keyDown(document, { key: 'Escape' })
    await waitFor(() => expect(screen.queryByTestId('chat-composer-menu')).toBeNull())

    await openMenu(field)
    fireEvent.mouseDown(document.body)
    await waitFor(() => expect(screen.queryByTestId('chat-composer-menu')).toBeNull())
  })
})
