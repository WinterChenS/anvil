import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, describe, expect, it } from 'vitest'
import { useState, type ChangeEvent } from 'react'
import { AppRoutes } from '../../App'
import { isControlChar, sanitizeInputEdit, sanitizeInputText } from '../../design/inputText'
import { installInputSanitizer } from '../inputSanitizer'

const cleanups: Array<() => void> = []

function installForTest(): () => void {
  const uninstall = installInputSanitizer()
  cleanups.push(uninstall)
  return uninstall
}

afterEach(() => {
  cleanup()
  while (cleanups.length > 0) cleanups.pop()?.()
  window.localStorage.clear()
})

function ControlledField({
  type = 'text',
  initial = '',
  multiline = false,
  testId = 'field',
}: {
  type?: string
  initial?: string
  multiline?: boolean
  testId?: string
}) {
  const [value, setValue] = useState(initial)
  const props = {
    'data-testid': testId,
    value,
    onChange: (event: ChangeEvent<HTMLInputElement | HTMLTextAreaElement>) =>
      setValue(event.target.value),
  }
  return (
    <>
      {multiline ? <textarea {...props} /> : <input type={type} {...props} />}
      <output data-testid={`${testId}-state`}>{value}</output>
    </>
  )
}

describe('shared input text helpers', () => {
  it('identifies and strips only non-printable C0/C1 controls', () => {
    expect(isControlChar(0x1d)).toBe(true)
    expect(isControlChar(0x00)).toBe(true)
    expect(isControlChar(0x08)).toBe(true)
    expect(isControlChar(0x7f)).toBe(true)
    expect(isControlChar(0x9f)).toBe(true)
    expect(isControlChar(0x09)).toBe(false)
    expect(isControlChar(0x0a)).toBe(false)
    expect(isControlChar(0x20)).toBe(false)

    const raw = '第一行\u001d\u001d\n第二行\t😀\u0000\u0007\u000b\u000c\u007f\u0085\u009f'
    expect(sanitizeInputText(raw)).toBe('第一行\n第二行\t😀')
    expect(sanitizeInputText('café 中文 👩‍💻')).toBe('café 中文 👩‍💻')
  })

  it('moves the caret left by removed controls and preserves a clean selection', () => {
    expect(sanitizeInputEdit('ab\u001d\u001dcd', 4, 4)).toEqual({
      value: 'abcd',
      start: 2,
      end: 2,
      changed: true,
    })
    expect(sanitizeInputEdit('ab\u001dcd', 1, 4)).toEqual({
      value: 'abcd',
      start: 1,
      end: 3,
      changed: true,
    })
    expect(sanitizeInputEdit('abcd', 1, 3)).toEqual({
      value: 'abcd',
      start: 1,
      end: 3,
      changed: false,
    })
  })
})

describe('global input sanitizer', () => {
  it('cleans controlled textarea edits and keeps DOM, state and caret in sync', () => {
    installForTest()
    render(<ControlledField multiline testId="ta" />)
    const field = screen.getByTestId('ta') as HTMLTextAreaElement

    fireEvent.change(field, {
      target: { value: 'a\u001d\u001db', selectionStart: 3, selectionEnd: 3 },
    })

    expect(field.value).toBe('ab')
    expect(screen.getByTestId('ta-state')).toHaveTextContent('ab')
    expect(field.selectionStart).toBe(1)
    expect(field.selectionEnd).toBe(1)
  })

  it('cleans controlled text, search and password inputs', () => {
    installForTest()
    render(
      <>
        <ControlledField type="text" testId="text" />
        <ControlledField type="search" testId="search" />
        <ControlledField type="password" testId="password" />
      </>,
    )

    for (const testId of ['text', 'search', 'password']) {
      const field = screen.getByTestId(testId) as HTMLInputElement
      fireEvent.change(field, {
        target: { value: 'a\u001d\u001db', selectionStart: 3, selectionEnd: 3 },
      })
      expect(field.value, testId).toBe('ab')
      expect(screen.getByTestId(`${testId}-state`), testId).toHaveTextContent('ab')
      expect(field.selectionStart, testId).toBe(1)
      expect(field.selectionEnd, testId).toBe(1)
    }
  })

  it('cleans email, url and tel inputs without relying on selection APIs', () => {
    installForTest()
    render(
      <>
        <ControlledField type="email" testId="email" />
        <ControlledField type="url" testId="url" />
        <ControlledField type="tel" testId="tel" />
      </>,
    )
    for (const testId of ['email', 'url', 'tel']) {
      const field = screen.getByTestId(testId) as HTMLInputElement
      fireEvent.change(field, { target: { value: 'a\u001d\u001db' } })
      expect(field.value, testId).toBe('ab')
      expect(screen.getByTestId(`${testId}-state`), testId).toHaveTextContent('ab')
    }
  })

  it('keeps DOM clean when an edit contains only control characters', () => {
    installForTest()
    render(<ControlledField multiline initial="ab" testId="ta" />)
    const field = screen.getByTestId('ta') as HTMLTextAreaElement

    fireEvent.change(field, {
      target: { value: 'ab\u001d\u001d', selectionStart: 4, selectionEnd: 4 },
    })

    expect(field.value).toBe('ab')
    expect(screen.getByTestId('ta-state')).toHaveTextContent('ab')
    expect(field.selectionStart).toBe(2)
    expect(field.selectionEnd).toBe(2)

    // A later ordinary edit still reaches React state.
    fireEvent.change(field, {
      target: { value: 'abc', selectionStart: 3, selectionEnd: 3 },
    })
    expect(field.value).toBe('abc')
    expect(screen.getByTestId('ta-state')).toHaveTextContent('abc')
  })

  it('leaves ordinary text, newlines, tabs, Chinese, emoji and combining marks alone', () => {
    installForTest()
    const ordinary = 'café 中文 👩‍💻\n第二行\t空格'
    render(<ControlledField multiline testId="ta" />)
    const field = screen.getByTestId('ta') as HTMLTextAreaElement
    fireEvent.change(field, {
      target: { value: ordinary, selectionStart: 3, selectionEnd: 5 },
    })
    expect(field.value).toBe(ordinary)
    expect(screen.getByTestId('ta-state').textContent).toBe(ordinary)
    expect(field.selectionStart).toBe(3)
    expect(field.selectionEnd).toBe(5)
  })

  it('does not touch checkbox, number, hidden or file controls', () => {
    installForTest()
    const { container } = render(
      <>
        <input type="checkbox" data-testid="checkbox" defaultChecked />
        <input type="number" data-testid="number" defaultValue="12" />
        <input type="hidden" data-testid="hidden" defaultValue="seed" />
        <input type="file" data-testid="file" />
      </>,
    )
    const setNative = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set
    const checkbox = screen.getByTestId('checkbox') as HTMLInputElement
    const hidden = screen.getByTestId('hidden') as HTMLInputElement
    setNative?.call(checkbox, 'a\u001d')
    setNative?.call(hidden, 'a\u001d')

    const file = container.querySelector('input[type="file"]') as HTMLInputElement
    for (const field of [checkbox, screen.getByTestId('number'), hidden, file]) {
      field.dispatchEvent(new Event('input', { bubbles: true }))
    }

    expect(checkbox.value).toBe('a\u001d')
    expect(hidden.value).toBe('a\u001d')
    expect(screen.getByTestId('number')).toHaveValue(12)
    expect((screen.getByTestId('file') as HTMLInputElement).value).toBe('')
  })

  it('cleans native DOM input events without React', () => {
    installForTest()
    const input = document.createElement('input')
    input.value = 'a\u001d\u001db'
    document.body.appendChild(input)
    input.dispatchEvent(new Event('input', { bubbles: true }))
    expect(input.value).toBe('ab')
    input.remove()
  })

  it('skips active IME composition and cleans once composition ends', () => {
    installForTest()
    render(<ControlledField multiline testId="ta" />)
    const field = screen.getByTestId('ta') as HTMLTextAreaElement

    fireEvent.compositionStart(field)
    fireEvent.change(field, {
      target: { value: '你\u001d好', selectionStart: 2, selectionEnd: 2 },
    })
    // Composition owns the value and selection until it commits.
    expect(field.value).toBe('你\u001d好')

    fireEvent.compositionEnd(field)
    expect(field.value).toBe('你好')
    expect(screen.getByTestId('ta-state').textContent).toBe('你好')
  })

  it('shares listeners across repeated installs and stops after the last cleanup', () => {
    const first = installForTest()
    const second = installForTest()
    const input = document.createElement('input')
    document.body.appendChild(input)

    input.value = 'a\u001d'
    input.dispatchEvent(new Event('input', { bubbles: true }))
    expect(input.value).toBe('a')

    first()
    first() // idempotent
    input.value = 'b\u001d'
    input.dispatchEvent(new Event('input', { bubbles: true }))
    expect(input.value).toBe('b')

    second()
    second() // idempotent
    input.value = 'c\u001d'
    input.dispatchEvent(new Event('input', { bubbles: true }))
    expect(input.value).toBe('c\u001d')
    input.remove()
  })

  it('cleans a real Settings search field mounted through AppRoutes', async () => {
    render(
      <MemoryRouter initialEntries={['/settings']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    const input = (await screen.findByTestId('settings-nav-search')) as HTMLInputElement
    await waitFor(() => expect(input).not.toBeDisabled())

    fireEvent.change(input, {
      target: { value: '模型\u001d\u001d', selectionStart: 4, selectionEnd: 4 },
    })

    expect(input.value).toBe('模型')
    expect(input.selectionStart).toBe(2)
    expect(screen.getByTestId('settings-nav-models')).toBeInTheDocument()
    expect(screen.queryByTestId('settings-nav-empty')).toBeNull()
  })
})
