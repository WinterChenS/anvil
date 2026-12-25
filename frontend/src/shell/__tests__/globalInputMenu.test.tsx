import { useState } from 'react'
import { createPortal } from 'react-dom'
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { LanguageProvider } from '../../i18n/LanguageProvider'
import type { TauriInternals } from '../../host/tauri'
import { GlobalTextContextMenu } from '../GlobalTextContextMenu'

function mount(ui: React.ReactNode) {
  return render(
    <LanguageProvider>
      {ui}
      <GlobalTextContextMenu />
    </LanguageProvider>,
  )
}

function installClipboard(
  options: { readText?: () => Promise<string>; writeText?: (text: string) => Promise<void> } = {},
) {
  const readText = vi.fn(options.readText ?? (async () => ''))
  const writeText = vi.fn(options.writeText ?? (async () => undefined))
  Object.defineProperty(navigator, 'clipboard', {
    value: { readText, writeText },
    configurable: true,
  })
  return { readText, writeText }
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

function ControlledInput({
  initial = 'hello world',
  type = 'text',
  readOnly = false,
  disabled = false,
  onChange,
}: {
  initial?: string
  type?: string
  readOnly?: boolean
  disabled?: boolean
  onChange?: (value: string) => void
}) {
  const [value, setValue] = useState(initial)
  return (
    <input
      data-testid="plain-input"
      type={type}
      readOnly={readOnly}
      disabled={disabled}
      value={value}
      onChange={(event) => {
        onChange?.(event.target.value)
        setValue(event.target.value)
      }}
    />
  )
}

function ControlledTextarea({
  initial = 'hello world',
  readOnly = false,
  onChange,
}: {
  initial?: string
  readOnly?: boolean
  onChange?: (value: string) => void
}) {
  const [value, setValue] = useState(initial)
  return (
    <textarea
      data-testid="plain-textarea"
      readOnly={readOnly}
      value={value}
      onChange={(event) => {
        onChange?.(event.target.value)
        setValue(event.target.value)
      }}
    />
  )
}

function selectRange(field: HTMLInputElement | HTMLTextAreaElement, start: number, end: number) {
  field.focus()
  field.setSelectionRange(start, end)
}

async function openMenu(field: HTMLElement, x = 120, y = 140) {
  const notPrevented = fireEvent.contextMenu(field, { clientX: x, clientY: y })
  expect(notPrevented).toBe(false)
  return screen.findByTestId('chat-composer-menu')
}

async function closeWithEscape() {
  fireEvent.keyDown(document, { key: 'Escape' })
  await waitFor(() => expect(screen.queryByTestId('chat-composer-menu')).toBeNull())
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

describe('global text input context menu', () => {
  it('opens on a plain controlled input and pastes, copies, cuts, deletes and selects all', async () => {
    const { writeText } = installClipboard({ readText: async () => 'there' })
    const onChange = vi.fn()
    mount(<ControlledInput onChange={onChange} />)
    const field = screen.getByTestId('plain-input') as HTMLInputElement
    selectRange(field, 6, 11)

    const menu = await openMenu(field)
    expect(menu).toHaveAttribute('role', 'menu')
    expect(menu).toHaveTextContent('剪切')
    expect(menu).toHaveTextContent('复制')
    expect(menu).toHaveTextContent('粘贴')
    expect(menu).toHaveTextContent('删除')
    expect(menu).toHaveTextContent('全选')
    await waitFor(() => expect(screen.getByTestId('chat-composer-menu-paste')).toBeEnabled())
    await userEvent.click(screen.getByTestId('chat-composer-menu-paste'))
    await waitFor(() => expect(field.value).toBe('hello there'))
    expect(field.selectionStart).toBe(11)
    expect(field.selectionEnd).toBe(11)
    expect(document.activeElement).toBe(field)
    expect(onChange).toHaveBeenLastCalledWith('hello there')
    expect(screen.queryByTestId('chat-composer-menu')).toBeNull()

    selectRange(field, 1, 4)
    await openMenu(field)
    await userEvent.click(screen.getByTestId('chat-composer-menu-copy'))
    await waitFor(() => expect(writeText).toHaveBeenCalledWith('ell'))
    expect(document.activeElement).toBe(field)
    expect(field.selectionStart).toBe(1)
    expect(field.selectionEnd).toBe(4)
    expect(screen.queryByTestId('chat-composer-menu')).toBeNull()

    await openMenu(field)
    await userEvent.click(screen.getByTestId('chat-composer-menu-cut'))
    await waitFor(() => expect(field.value).toBe('ho there'))
    expect(field.selectionStart).toBe(1)
    expect(field.selectionEnd).toBe(1)
    expect(onChange).toHaveBeenLastCalledWith('ho there')

    selectRange(field, 0, 2)
    await openMenu(field)
    await userEvent.click(screen.getByTestId('chat-composer-menu-delete'))
    await waitFor(() => expect(field.value).toBe(' there'))
    expect(field.selectionStart).toBe(0)
    expect(field.selectionEnd).toBe(0)

    await openMenu(field)
    await userEvent.click(screen.getByTestId('chat-composer-menu-select-all'))
    await waitFor(() => expect(screen.queryByTestId('chat-composer-menu')).toBeNull())
    expect(document.activeElement).toBe(field)
    expect(field.selectionStart).toBe(0)
    expect(field.selectionEnd).toBe(field.value.length)
  })

  it('opens on a non-composer textarea and edits its controlled value', async () => {
    installClipboard({ readText: async () => 'world' })
    const onChange = vi.fn()
    mount(<ControlledTextarea initial="hello " onChange={onChange} />)
    const field = screen.getByTestId('plain-textarea') as HTMLTextAreaElement
    selectRange(field, 6, 6)
    await openMenu(field)
    await waitFor(() => expect(screen.getByTestId('chat-composer-menu-paste')).toBeEnabled())
    await userEvent.click(screen.getByTestId('chat-composer-menu-paste'))
    await waitFor(() => expect(field.value).toBe('hello world'))
    expect(field.selectionStart).toBe(11)
    expect(onChange).toHaveBeenLastCalledWith('hello world')
  })

  it('supports every text-like input type and disables copy/cut for passwords', async () => {
    installClipboard({ readText: async () => 'pasted' })
    mount(
      <>
        {['text', 'search', 'email', 'url', 'tel', 'password'].map((type) => (
          <input key={type} data-testid={`input-${type}`} type={type} defaultValue="secret" />
        ))}
      </>,
    )
    for (const type of ['text', 'search', 'email', 'url', 'tel', 'password']) {
      const field = screen.getByTestId(`input-${type}`) as HTMLInputElement
      await openMenu(field)
      if (type === 'password') {
        expect(screen.getByTestId('chat-composer-menu-copy')).toBeDisabled()
        expect(screen.getByTestId('chat-composer-menu-cut')).toBeDisabled()
        await waitFor(() => expect(screen.getByTestId('chat-composer-menu-paste')).toBeEnabled())
      }
      await closeWithEscape()
    }
  })

  it('gates actions by selection, value, clipboard and readOnly state', async () => {
    installClipboard({ readText: async () => '' })
    mount(<ControlledInput initial="" />)
    let field = screen.getByTestId('plain-input') as HTMLInputElement
    await openMenu(field)
    await waitFor(() => expect(screen.getByTestId('chat-composer-menu-paste')).toBeDisabled())
    expect(screen.getByTestId('chat-composer-menu-cut')).toBeDisabled()
    expect(screen.getByTestId('chat-composer-menu-copy')).toBeDisabled()
    expect(screen.getByTestId('chat-composer-menu-delete')).toBeDisabled()
    expect(screen.getByTestId('chat-composer-menu-select-all')).toBeDisabled()
    await closeWithEscape()

    cleanup()
    installClipboard({ readText: async () => 'clip' })
    mount(<ControlledInput initial="abcdef" readOnly />)
    field = screen.getByTestId('plain-input') as HTMLInputElement
    selectRange(field, 1, 4)
    await openMenu(field)
    await waitFor(() => expect(screen.getByTestId('chat-composer-menu-paste')).toBeDisabled())
    expect(screen.getByTestId('chat-composer-menu-cut')).toBeDisabled()
    expect(screen.getByTestId('chat-composer-menu-delete')).toBeDisabled()
    expect(screen.getByTestId('chat-composer-menu-copy')).toBeEnabled()
    expect(screen.getByTestId('chat-composer-menu-select-all')).toBeEnabled()
    await closeWithEscape()

    cleanup()
    installClipboard({ readText: async () => 'clip' })
    mount(<ControlledInput initial="abcdef" />)
    field = screen.getByTestId('plain-input') as HTMLInputElement
    selectRange(field, 2, 2)
    await openMenu(field)
    await waitFor(() => expect(screen.getByTestId('chat-composer-menu-paste')).toBeEnabled())
    expect(screen.getByTestId('chat-composer-menu-cut')).toBeDisabled()
    expect(screen.getByTestId('chat-composer-menu-copy')).toBeDisabled()
    expect(screen.getByTestId('chat-composer-menu-delete')).toBeDisabled()
    expect(screen.getByTestId('chat-composer-menu-select-all')).toBeEnabled()
  })

  it('does not open for disabled text inputs, checkbox, number or non-input areas', async () => {
    mount(
      <>
        <ControlledInput disabled />
        <input data-testid="checkbox" type="checkbox" defaultChecked />
        <input data-testid="number" type="number" defaultValue="3" />
        <div data-testid="plain-div">text</div>
      </>,
    )
    const disabled = screen.getByTestId('plain-input') as HTMLInputElement
    expect(fireEvent.contextMenu(disabled)).toBe(false)
    expect(screen.queryByTestId('chat-composer-menu')).toBeNull()

    const checkbox = screen.getByTestId('checkbox') as HTMLInputElement
    expect(fireEvent.contextMenu(checkbox)).toBe(true)
    expect(screen.queryByTestId('chat-composer-menu')).toBeNull()

    const number = screen.getByTestId('number') as HTMLInputElement
    expect(fireEvent.contextMenu(number)).toBe(true)
    expect(screen.queryByTestId('chat-composer-menu')).toBeNull()

    const div = screen.getByTestId('plain-div') as HTMLDivElement
    expect(fireEvent.contextMenu(div)).toBe(true)
    expect(screen.queryByTestId('chat-composer-menu')).toBeNull()
  })

  it('works for inputs mounted through a portal and for contenteditable hosts', async () => {
    installClipboard({ readText: async () => ' world' })
    mount(
      <>
        {createPortal(<ControlledTextarea initial="portal text" />, document.body)}
        <div data-testid="editor" contentEditable suppressContentEditableWarning>
          <span data-testid="editor-child">hello</span>
        </div>
      </>,
    )

    const portalField = screen.getByTestId('plain-textarea') as HTMLTextAreaElement
    selectRange(portalField, 12, 12)
    await openMenu(portalField)
    await waitFor(() => expect(screen.getByTestId('chat-composer-menu-paste')).toBeEnabled())
    await userEvent.click(screen.getByTestId('chat-composer-menu-paste'))
    await waitFor(() => expect(portalField.value).toBe('portal text world'))
    await closeWithEscape()

    const child = screen.getByTestId('editor-child') as HTMLSpanElement
    await openMenu(child)
    await waitFor(() => expect(screen.getByTestId('chat-composer-menu-paste')).toBeEnabled())
    await userEvent.click(screen.getByTestId('chat-composer-menu-paste'))
    await waitFor(() => expect(screen.getByTestId('editor')).toHaveTextContent('hello world'))
  })

  it('removes its document listener when unmounted', () => {
    const external = document.createElement('input')
    document.body.appendChild(external)
    try {
      const view = mount(<ControlledInput />)
      view.unmount()
      expect(fireEvent.contextMenu(external)).toBe(true)
      expect(screen.queryByTestId('chat-composer-menu')).toBeNull()
    } finally {
      external.remove()
    }
  })

  it('reads clipboard through the Tauri host for a plain input without touching navigator', async () => {
    const { readText } = installClipboard({
      readText: async () => {
        throw new Error('navigator.clipboard.readText must not be called under Tauri')
      },
    })
    const invoke = installTauriHost(async (command) =>
      command === 'read_clipboard_text' ? '宿主文本' : null,
    )
    const onChange = vi.fn()
    mount(<ControlledInput onChange={onChange} />)
    const field = screen.getByTestId('plain-input') as HTMLInputElement
    selectRange(field, 6, 11)
    await openMenu(field)
    await waitFor(() => expect(screen.getByTestId('chat-composer-menu-paste')).toBeEnabled())
    expect(invoke).toHaveBeenCalledWith('read_clipboard_text', undefined)
    expect(readText).not.toHaveBeenCalled()

    await userEvent.click(screen.getByTestId('chat-composer-menu-paste'))
    await waitFor(() => expect(field.value).toBe('hello 宿主文本'))
    expect(field.selectionStart).toBe(10)
    expect(onChange).toHaveBeenLastCalledWith('hello 宿主文本')
    expect(readText).not.toHaveBeenCalled()
  })
})
