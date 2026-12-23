// The chip one file path from an answer becomes.
//
// Left and right click both open the same small menu. The menu is the only
// route to the system's own application, the file manager and the clipboard;
// both gestures reach the host, so both are worth pinning: a menu item that
// quietly calls nothing looks exactly like one that works.

import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { LanguageProvider } from '../../../i18n/LanguageProvider'
import type { LanguageEnvironment } from '../../../i18n/language'
import { FilePathLink } from '../FilePathLink'

const invokeHost = vi.fn(async (_command: string, _args?: unknown) => undefined)

vi.mock('../../../host/tauri', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../../../host/tauri')>()
  return { ...actual, invokeHost: (command: string, args?: unknown) => invokeHost(command, args) }
})

const environment: LanguageEnvironment = {
  initialLanguage: () => 'zh-CN',
  storage: { load: async () => undefined, save: async () => undefined },
  apply: () => undefined,
}

const NOTES = '/Volumes/x/notes/a.md'

function renderChip(options: { path?: string } = {}) {
  return render(
    <LanguageProvider environment={environment}>
      <FilePathLink path={options.path ?? NOTES} />
    </LanguageProvider>,
  )
}

function openMenu(path = NOTES) {
  renderChip({ path })
  fireEvent.contextMenu(screen.getByTestId('chat-file-link'))
  return screen.getByTestId('chat-file-menu')
}

beforeEach(() => {
  invokeHost.mockClear()
})

afterEach(() => cleanup())

describe('FilePathLink', () => {
  it('shows the file name and keeps the whole path in the tooltip', () => {
    renderChip()
    const chip = screen.getByTestId('chat-file-link')
    expect(chip).toHaveTextContent('a.md')
    expect(chip).toHaveAttribute('title', NOTES)
  })

  it('offers the four system actions behind a right click', () => {
    openMenu()
    const items = screen.getAllByRole('menuitem')
    expect(items).toHaveLength(4)
    expect(items.map((item) => item.textContent)).toEqual([
      '用默认应用打开',
      '在文件管理器中显示',
      '复制文件',
      '复制路径',
    ])
  })

  it('opens the file with the host when the reader asks for its own application', async () => {
    openMenu()
    await userEvent.click(screen.getByTestId('chat-file-menu-open'))
    expect(invokeHost).toHaveBeenCalledWith('path_open', { path: NOTES })
    expect(screen.queryByTestId('chat-file-menu')).toBeNull()
  })

  it('asks the host to reveal the file in the file manager', async () => {
    openMenu()
    await userEvent.click(screen.getByTestId('chat-file-menu-reveal'))
    expect(invokeHost).toHaveBeenCalledWith('path_reveal', { path: NOTES })
  })

  it('asks the host to copy the file itself', async () => {
    openMenu()
    await userEvent.click(screen.getByTestId('chat-file-menu-copy'))
    expect(invokeHost).toHaveBeenCalledWith('path_copy', { path: NOTES })
  })

  it('copies the path through the clipboard without asking the host', async () => {
    const writeText = vi.fn(async () => undefined)
    Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true })
    openMenu()
    await userEvent.click(screen.getByTestId('chat-file-menu-copy-path'))
    await waitFor(() => expect(writeText).toHaveBeenCalledWith(NOTES))
    expect(invokeHost).not.toHaveBeenCalled()
    // The menu confirms in place instead of vanishing with nothing to show.
    await waitFor(() => expect(screen.getByTestId('chat-file-menu-copy-path')).toHaveTextContent('已复制路径'))
  })

  it('closes on Escape', async () => {
    openMenu()
    expect(screen.getByTestId('chat-file-menu')).toBeInTheDocument()
    await userEvent.keyboard('{Escape}')
    expect(screen.queryByTestId('chat-file-menu')).toBeNull()
  })

  it('closes when the reader presses somewhere else', async () => {
    openMenu()
    fireEvent.mouseDown(document.body)
    expect(screen.queryByTestId('chat-file-menu')).toBeNull()
  })

  it('keeps the file menu from bubbling into the transcript selection menu', () => {
    const parentMenu = vi.fn()
    render(
      <LanguageProvider environment={environment}>
        <div onContextMenu={parentMenu}>
          <FilePathLink path={NOTES} />
        </div>
      </LanguageProvider>,
    )
    fireEvent.contextMenu(screen.getByTestId('chat-file-link'))
    expect(screen.getByTestId('chat-file-menu')).toBeInTheDocument()
    expect(parentMenu).not.toHaveBeenCalled()
  })

  it('opens the same menu on a plain click instead of opening the file', async () => {
    renderChip()
    const chip = screen.getByTestId('chat-file-link')
    await userEvent.click(chip)

    expect(screen.getByTestId('chat-file-menu')).toBeInTheDocument()
    expect(invokeHost).not.toHaveBeenCalled()
    expect(screen.getByTestId('chat-file-menu-open')).toHaveTextContent('用默认应用打开')
  })
})
