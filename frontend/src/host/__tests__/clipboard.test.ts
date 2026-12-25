import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { readClipboardText } from '../clipboard'
import type { TauriInternals } from '../tauri'

function installHost(invoke: (command: string, args?: Record<string, unknown>) => Promise<unknown>) {
  const mock = vi.fn(invoke)
  Object.defineProperty(window, '__TAURI_INTERNALS__', {
    configurable: true,
    value: { invoke: mock } as unknown as TauriInternals,
  })
  return mock
}

function removeHost() {
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
}

function installNavigatorClipboard(readText: () => Promise<string>) {
  const mock = vi.fn(readText)
  Object.defineProperty(navigator, 'clipboard', {
    value: { readText: mock },
    configurable: true,
  })
  return mock
}

beforeEach(() => {
  removeHost()
})

afterEach(() => {
  removeHost()
})

describe('readClipboardText', () => {
  it('reads through the Tauri host and never touches navigator.clipboard', async () => {
    const invoke = installHost(async (command) => (command === 'read_clipboard_text' ? '宿主文本' : null))
    const readText = installNavigatorClipboard(async () => {
      throw new Error('navigator clipboard must not be used under Tauri')
    })

    await expect(readClipboardText()).resolves.toEqual({ ok: true, text: '宿主文本' })
    expect(invoke).toHaveBeenCalledWith('read_clipboard_text', undefined)
    expect(readText).not.toHaveBeenCalled()
  })

  it('maps a null host clipboard to an empty successful read', async () => {
    installHost(async () => null)
    const readText = installNavigatorClipboard(async () => 'unused')

    await expect(readClipboardText()).resolves.toEqual({ ok: true, text: '' })
    expect(readText).not.toHaveBeenCalled()
  })

  it('reports a Tauri host failure as host:true without navigator fallback', async () => {
    installHost(async () => {
      throw new Error('host clipboard unavailable')
    })
    const readText = installNavigatorClipboard(async () => 'unused')

    await expect(readClipboardText()).resolves.toEqual({ ok: false, host: true })
    expect(readText).not.toHaveBeenCalled()
  })

  it('uses navigator.clipboard outside the Tauri host', async () => {
    const readText = installNavigatorClipboard(async () => '浏览器文本')

    await expect(readClipboardText()).resolves.toEqual({ ok: true, text: '浏览器文本' })
    expect(readText).toHaveBeenCalledTimes(1)
  })

  it('reports a browser failure or missing API as host:false', async () => {
    installNavigatorClipboard(async () => {
      throw new Error('denied')
    })
    await expect(readClipboardText()).resolves.toEqual({ ok: false, host: false })

    Object.defineProperty(navigator, 'clipboard', { value: undefined, configurable: true })
    await expect(readClipboardText()).resolves.toEqual({ ok: false, host: false })
  })
})
