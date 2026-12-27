// Composer attachments on /superbot: picker drawer, aliases, paste, drag-drop,
// send payload and the chips carried by sent user messages.

import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { AppRoutes } from '../../../App'
import type { TauriInternals } from '../../../host/tauri'
import {
  emptySuperbotContext,
  parseSuperbotSnapshot,
  type SuperbotCommand,
  type SuperbotSnapshot,
} from '../client'

function clone<T>(value: T): T {
  return JSON.parse(JSON.stringify(value)) as T
}

function enabledSnapshot(overrides: Partial<SuperbotSnapshot> = {}): SuperbotSnapshot {
  return {
    enabled: true,
    proactive: false,
    proactiveAutoReply: false,
    idleMinutes: 60,
    busy: false,
    messages: [],
    tasks: [],
    approvals: [],
    approvalHistory: [],
    pending: [],
    pendingHistory: [],
    goals: [],
    context: emptySuperbotContext(),
    capabilities: { version: 1, actions: [], capabilities: [] },
    ...overrides,
  }
}

function attachmentName(path: string): string {
  return path.replace(/[\\/]+$/, '').split(/[\\/]/).pop() || path
}

function applyHostCommand(state: SuperbotSnapshot, request: SuperbotCommand): SuperbotSnapshot {
  if (request.type !== 'send') return state
  const attachments = (request.attachments ?? []).map((attachment) => ({
    kind: attachment.kind,
    name: attachment.name ?? attachmentName(attachment.path),
    path: attachment.path,
    ...(attachment.label ? { label: attachment.label } : {}),
  }))
  return {
    ...state,
    messages: [
      ...state.messages,
      {
        id: `msg-${state.messages.length + 1}`,
        role: 'user',
        text: request.text,
        at: 1_000 + state.messages.length,
        attachments,
      },
    ],
  }
}

interface HostOptions {
  snapshot?: SuperbotSnapshot
  pickFiles?: string[] | (() => string[])
  pickFolder?: string | null | (() => string | null)
  pastedPaths?: string[] | (() => string)
  directories?: Set<string>
  failPaste?: boolean
  failCommand?: (request: SuperbotCommand) => string | null
  sendGate?: Promise<void>
}

function installHost(options: HostOptions = {}) {
  let current = clone(options.snapshot ?? enabledSnapshot())
  let pickFiles = options.pickFiles
  let pickFolder = options.pickFolder
  let pastedSeq = 0
  const calls: Array<{ command: string; args?: Record<string, unknown> }> = []
  const callbacks = new Map<number, (event: unknown) => void>()
  const listeners = new Map<string, (event: unknown) => void>()
  let callbackSeq = 0

  const invoke = vi.fn(async (command: string, args?: Record<string, unknown>) => {
    calls.push({ command, args })
    if (command === 'plugin:event|listen') {
      const callback = callbacks.get(Number(args?.handler))
      if (callback) listeners.set(String(args?.event ?? ''), callback)
      return null
    }
    if (command === 'plugin:event|unlisten') {
      listeners.delete(String(args?.event ?? ''))
      return null
    }
    if (command === 'superbot_snapshot') return clone(current)
    if (command === 'superbot_command') {
      const request = (args?.request ?? {}) as SuperbotCommand
      if (request.type === 'send' && options.sendGate) await options.sendGate
      const failure = options.failCommand?.(request)
      if (failure) throw new Error(failure)
      current = clone(applyHostCommand(current, request))
      return clone(current)
    }
    if (command === 'workspace_pick_files') {
      return clone(typeof pickFiles === 'function' ? pickFiles() : pickFiles ?? [])
    }
    if (command === 'workspace_pick') {
      return typeof pickFolder === 'function' ? pickFolder() : pickFolder ?? null
    }
    if (command === 'workspace_ensure') {
      const path = String(args?.path ?? '')
      if (options.directories?.has(path)) return path
      throw new Error(`${path} is a file, not a folder`)
    }
    if (command === 'save_pasted_image') {
      if (options.failPaste) throw new Error('paste write refused')
      pastedSeq += 1
      const configured = options.pastedPaths
      if (Array.isArray(configured)) return configured[pastedSeq - 1] ?? `/tmp/pasted-${pastedSeq}.png`
      if (typeof configured === 'function') return configured()
      return `/tmp/pasted-${pastedSeq}.png`
    }
    if (command === 'read_image_preview') return 'data:image/png;base64,AAAA'
    return null
  })

  Object.defineProperty(window, '__TAURI_INTERNALS__', {
    configurable: true,
    value: {
      invoke,
      transformCallback: (callback: (event: unknown) => void) => {
        callbackSeq += 1
        callbacks.set(callbackSeq, callback)
        return callbackSeq
      },
    } as unknown as TauriInternals,
  })

  return {
    invoke,
    calls,
    commands: (command: string) => calls.filter((call) => call.command === command),
    commandCalls: () =>
      calls
        .filter((call) => call.command === 'superbot_command')
        .map((call) => (call.args?.request ?? {}) as SuperbotCommand),
    hasListener: (event: string) => listeners.has(event),
    triggerEvent(event: string, payload: unknown = {}) {
      const listener = listeners.get(event)
      if (!listener) throw new Error(`${event} listener is not registered`)
      listener({ event, id: 0, payload })
    },
    setSnapshot(next: SuperbotSnapshot) {
      current = clone(next)
    },
    setPickFiles(next: string[] | (() => string[])) {
      pickFiles = next
    },
  }
}

function renderAt() {
  return render(
    <MemoryRouter initialEntries={['/superbot']}>
      <AppRoutes />
    </MemoryRouter>,
  )
}

function shotFile(name = 'image.png'): File {
  return new File([new Uint8Array([1, 2, 3])], name, { type: 'image/png' })
}

function pastePicture(field: HTMLElement, file = shotFile()) {
  fireEvent.paste(field, {
    clipboardData: {
      items: [{ kind: 'file', type: file.type, getAsFile: () => file }],
    },
  })
}

function dragEventWithFiles(files: File[], types = ['Files']) {
  return { dataTransfer: { types, files, dropEffect: 'none' } }
}

beforeEach(() => {
  window.localStorage.clear()
  document.documentElement.lang = 'zh-CN'
  document.title = ''
})

afterEach(() => {
  cleanup()
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
})

describe('superbot client attachment parsing', () => {
  const base = {
    enabled: true,
    proactive: false,
    idleMinutes: 60,
    busy: false,
    tasks: [],
    approvals: [],
    approvalHistory: [],
    pending: [],
    pendingHistory: [],
    goals: [],
    context: emptySuperbotContext(),
    capabilities: { version: 1, actions: [], capabilities: [] },
  }

  it('defaults legacy messages to an empty attachment list and keeps new metadata', () => {
    const parsed = parseSuperbotSnapshot({
      ...base,
      messages: [
        { id: 'legacy', role: 'user', text: '旧消息', at: 1_000 },
        {
          id: 'with-files',
          role: 'user',
          text: '',
          at: 2_000,
          attachments: [
            { kind: 'file', name: 'shot.png', path: '/tmp/shot.png', label: '[图片1]', bytes: 12 },
            { kind: 'dir', name: 'docs', path: '/tmp/docs' },
          ],
        },
      ],
    })
    expect(parsed.messages[0].attachments).toEqual([])
    expect(parsed.messages[1].attachments).toEqual([
      { kind: 'file', name: 'shot.png', path: '/tmp/shot.png', label: '[图片1]', bytes: 12 },
      { kind: 'dir', name: 'docs', path: '/tmp/docs' },
    ])
  })

  it('rejects a malformed present attachment list instead of trusting it', () => {
    const snapshotWith = (attachments: unknown) => ({
      ...base,
      messages: [{ id: 'm1', role: 'user', text: 'x', at: 1_000, attachments }],
    })
    expect(() => parseSuperbotSnapshot(snapshotWith({}))).toThrow(
      'messages[0].attachments must be an array',
    )
    expect(() =>
      parseSuperbotSnapshot(
        snapshotWith([{ kind: 'image', name: 'a', path: '/tmp/a' }]),
      ),
    ).toThrow('messages[0].attachments[0].kind is not valid')
    expect(() =>
      parseSuperbotSnapshot(
        snapshotWith([{ kind: 'file', name: 'a', path: '/tmp/a', bytes: -1 }]),
      ),
    ).toThrow('messages[0].attachments[0].bytes must be a non-negative integer')
    expect(() =>
      parseSuperbotSnapshot(
        snapshotWith([{ kind: 'file', name: 'a', path: '/tmp/a', label: 4 }]),
      ),
    ).toThrow('label must be a string')
  })
})

describe('superbot composer attachment menu', () => {
  it('opens the + drawer, attaches picked files and a folder at the caret, and closes on selection', async () => {
    const host = installHost({
      pickFiles: ['/tmp/spec.txt', '/tmp/report.pdf'],
      pickFolder: '/tmp/docs',
    })
    const user = userEvent.setup()
    renderAt()
    const composer = await screen.findByTestId('superbot-composer')
    await user.type(composer, '请比较 ')

    await user.click(screen.getByTestId('superbot-composer-plus'))
    expect(screen.getByTestId('superbot-attachment-drawer')).toBeInTheDocument()
    await user.click(screen.getByTestId('superbot-add-file'))

    await waitFor(() =>
      expect(screen.getByTestId('superbot-composer-attachments')).toBeInTheDocument(),
    )
    expect(screen.queryByTestId('superbot-attachment-drawer')).toBeNull()
    expect(composer).toHaveValue('请比较 [文件1] [文件2] ')
    expect(composer).toHaveFocus()
    expect(screen.getByTestId('superbot-composer-attachment-0')).toHaveTextContent('[文件1]')
    expect(screen.getByTestId('superbot-composer-attachment-0')).toHaveTextContent('spec.txt')
    expect(screen.getByTestId('superbot-composer-attachment-1')).toHaveTextContent('[文件2]')
    expect(screen.getByTestId('superbot-composer-attachment-1')).toHaveTextContent('report.pdf')
    expect(host.commands('workspace_pick_files')).toHaveLength(1)

    await user.click(screen.getByTestId('superbot-composer-plus'))
    await user.click(screen.getByTestId('superbot-add-dir'))
    await waitFor(() =>
      expect(screen.getByTestId('superbot-composer-attachment-2')).toHaveTextContent('[文件夹1]'),
    )
    expect(screen.getByTestId('superbot-composer-attachment-2')).toHaveTextContent('docs')
    expect(composer).toHaveValue('请比较 [文件1] [文件2] [文件夹1] ')
    expect(host.commands('workspace_pick')).toHaveLength(1)
  })

  it('closes the drawer on Escape and on an outside press, and disables the button when off or full', async () => {
    const host = installHost({ pickFiles: Array.from({ length: 9 }, (_, index) => `/tmp/f${index + 1}.txt`) })
    const user = userEvent.setup()
    renderAt()
    await screen.findByTestId('superbot-composer')

    await user.click(screen.getByTestId('superbot-composer-plus'))
    expect(screen.getByTestId('superbot-attachment-drawer')).toBeInTheDocument()
    fireEvent.keyDown(document, { key: 'Escape' })
    expect(screen.queryByTestId('superbot-attachment-drawer')).toBeNull()
    expect(screen.getByTestId('superbot-composer-plus')).toHaveFocus()

    await user.click(screen.getByTestId('superbot-composer-plus'))
    expect(screen.getByTestId('superbot-attachment-drawer')).toBeInTheDocument()
    fireEvent.mouseDown(document.body)
    expect(screen.queryByTestId('superbot-attachment-drawer')).toBeNull()

    cleanup()
    installHost({ snapshot: enabledSnapshot({ enabled: false }) })
    renderAt()
    await screen.findByTestId('superbot-disabled')
    await screen.findByTestId('superbot-composer')
    expect(screen.getByTestId('superbot-composer-plus')).toBeDisabled()
    await user.click(screen.getByTestId('superbot-composer-plus'))
    expect(screen.queryByTestId('superbot-attachment-drawer')).toBeNull()
    expect(host.commandCalls().every((call) => call.type === 'visible')).toBe(true)
  })

  it('removes a chip with its token, dedupes re-picks and caps at eight attachments', async () => {
    const host = installHost({ pickFiles: ['/tmp/spec.txt'] })
    const user = userEvent.setup()
    renderAt()
    const composer = await screen.findByTestId('superbot-composer')

    await user.click(screen.getByTestId('superbot-composer-plus'))
    await user.click(screen.getByTestId('superbot-add-file'))
    await waitFor(() => expect(composer).toHaveValue('[文件1] '))

    await user.click(screen.getByTestId('superbot-composer-attachment-remove-0'))
    expect(screen.queryByTestId('superbot-composer-attachments')).toBeNull()
    expect(composer).toHaveValue('')

    // Re-picking the same path updates metadata without a second chip or token.
    host.setPickFiles(['/tmp/spec.txt'])
    await user.click(screen.getByTestId('superbot-composer-plus'))
    await user.click(screen.getByTestId('superbot-add-file'))
    await waitFor(() => expect(composer).toHaveValue('[文件1] '))
    await user.click(screen.getByTestId('superbot-composer-plus'))
    await user.click(screen.getByTestId('superbot-add-file'))
    await waitFor(() => expect(screen.getAllByTestId(/^superbot-composer-attachment-\d+$/)).toHaveLength(1))
    expect(composer).toHaveValue('[文件1] ')
    expect(host.commandCalls().some((call) => call.type === 'send')).toBe(false)

    // Nine picked files fill only eight slots and report the limit safely.
    cleanup()
    installHost({
      pickFiles: Array.from({ length: 9 }, (_, index) => `/tmp/limit-${index + 1}.txt`),
    })
    renderAt()
    await screen.findByTestId('superbot-composer')
    await user.click(screen.getByTestId('superbot-composer-plus'))
    await user.click(screen.getByTestId('superbot-add-file'))
    await waitFor(() =>
      expect(screen.getAllByTestId(/^superbot-composer-attachment-\d+$/)).toHaveLength(8),
    )
    expect(screen.getByTestId('superbot-composer-plus')).toBeDisabled()
    expect(screen.getByTestId('superbot-action-error')).toHaveTextContent('最多添加 8 个附件')
    expect(screen.getByTestId('superbot-composer')).toHaveValue(
      '[文件1] [文件2] [文件3] [文件4] [文件5] [文件6] [文件7] [文件8] ',
    )
  })
})

describe('superbot composer paste and drag-drop', () => {
  it('saves a pasted screenshot once despite an echoed paste and leaves text paste alone', async () => {
    const host = installHost({ pastedPaths: ['/tmp/pasted-1.png'] })
    renderAt()
    const composer = await screen.findByTestId('superbot-composer')

    const shot = shotFile()
    pastePicture(composer, shot)
    pastePicture(composer, shot)
    await waitFor(() =>
      expect(screen.getByTestId('superbot-composer-attachment-0')).toHaveTextContent('[图片1]'),
    )
    expect(host.commands('save_pasted_image')).toHaveLength(1)
    expect(screen.getAllByTestId(/^superbot-composer-attachment-\d+$/)).toHaveLength(1)
    expect(screen.getByTestId('superbot-composer-attachment-0')).toHaveTextContent('pasted-1.png')
    expect(composer).toHaveValue('[图片1] ')

    // A plain text clipboard paste is never taken over by the picture path.
    fireEvent.paste(composer, {
      clipboardData: {
        items: [{ kind: 'string', type: 'text/plain', getAsFile: () => null }],
      },
    })
    expect(host.commands('save_pasted_image')).toHaveLength(1)
    expect(composer).toHaveValue('[图片1] ')
  })

  it('reports a failed screenshot save safely and ignores pastes while disabled', async () => {
    installHost({ failPaste: true })
    renderAt()
    const composer = await screen.findByTestId('superbot-composer')
    pastePicture(composer, shotFile('fail.png'))
    await waitFor(() =>
      expect(screen.getByTestId('superbot-action-error')).toHaveTextContent('paste write refused'),
    )
    expect(screen.queryByTestId('superbot-composer-attachments')).toBeNull()

    cleanup()
    const disabled = installHost({ snapshot: enabledSnapshot({ enabled: false }) })
    renderAt()
    await screen.findByTestId('superbot-disabled')
    pastePicture(await screen.findByTestId('superbot-composer'), shotFile('off.png'))
    expect(disabled.commands('save_pasted_image')).toHaveLength(0)
    expect(screen.queryByTestId('superbot-composer-attachments')).toBeNull()
  })

  it('shows the drop overlay for DOM file drags, saves dropped images and notices non-image files', async () => {
    const host = installHost({ pastedPaths: ['/tmp/dropped-1.png'] })
    renderAt()
    await screen.findByTestId('superbot-composer')
    const page = screen.getByTestId('superbot-page')

    fireEvent.dragEnter(page, dragEventWithFiles([]))
    expect(screen.getByTestId('superbot-drop-overlay')).toBeInTheDocument()
    fireEvent.dragLeave(page)
    expect(screen.queryByTestId('superbot-drop-overlay')).toBeNull()

    fireEvent.dragEnter(page, dragEventWithFiles([]))
    fireEvent.dragOver(page, dragEventWithFiles([]))
    expect(screen.getByTestId('superbot-drop-overlay')).toBeInTheDocument()
    fireEvent.drop(page, dragEventWithFiles([shotFile('drop.png')]))
    await waitFor(() =>
      expect(screen.getByTestId('superbot-composer-attachment-0')).toHaveTextContent('[图片1]'),
    )
    expect(screen.queryByTestId('superbot-drop-overlay')).toBeNull()
    expect(host.commands('save_pasted_image')).toHaveLength(1)
    expect(screen.getByTestId('superbot-composer-attachment-0')).toHaveTextContent('dropped-1.png')

    // A dropped non-image file carries no path in the DOM event; the native
    // Tauri path is required, so a safe notice explains what to do instead.
    const textFile = new File(['hello'], 'notes.txt', { type: 'text/plain' })
    fireEvent.drop(page, dragEventWithFiles([textFile]))
    await waitFor(() =>
      expect(screen.getByTestId('superbot-action-error')).toHaveTextContent('没有本机路径'),
    )
    expect(screen.getAllByTestId(/^superbot-composer-attachment-\d+$/)).toHaveLength(1)
  })

  it('classifies native Tauri dropped paths into folders and files and dedupes repeats', async () => {
    const host = installHost({ directories: new Set(['/tmp/project']) })
    const view = renderAt()
    await screen.findByTestId('superbot-composer')
    await waitFor(() => expect(host.hasListener('tauri://drag-drop')).toBe(true))
    await waitFor(() => expect(host.hasListener('tauri://drag-enter')).toBe(true))

    act(() => {
      host.triggerEvent('tauri://drag-enter', { paths: ['/tmp/project'], position: { x: 1, y: 1 } })
    })
    expect(screen.getByTestId('superbot-drop-overlay')).toBeInTheDocument()
    act(() => {
      host.triggerEvent('tauri://drag-leave', {})
    })
    expect(screen.queryByTestId('superbot-drop-overlay')).toBeNull()

    act(() => {
      host.triggerEvent('tauri://drag-enter', { paths: ['/tmp/project'], position: { x: 1, y: 1 } })
      host.triggerEvent('tauri://drag-drop', {
        paths: ['/tmp/project', '/tmp/report.pdf'],
        position: { x: 1, y: 1 },
      })
    })
    await waitFor(() =>
      expect(screen.getByTestId('superbot-composer-attachment-1')).toHaveTextContent('[文件1]'),
    )
    expect(screen.getByTestId('superbot-composer-attachment-0')).toHaveTextContent('[文件夹1]')
    expect(screen.getByTestId('superbot-composer-attachment-0')).toHaveTextContent('project')
    expect(screen.getByTestId('superbot-composer-attachment-1')).toHaveTextContent('report.pdf')
    expect(screen.queryByTestId('superbot-drop-overlay')).toBeNull()
    expect(screen.getByTestId('superbot-composer')).toHaveValue('[文件夹1] [文件1] ')

    // The same paths arriving twice never become duplicate chips or tokens.
    act(() => {
      host.triggerEvent('tauri://drag-drop', {
        paths: ['/tmp/project', '/tmp/report.pdf'],
        position: { x: 1, y: 1 },
      })
    })
    await waitFor(() =>
      expect(host.commands('workspace_ensure')).toHaveLength(4),
    )
    expect(screen.getAllByTestId(/^superbot-composer-attachment-\d+$/)).toHaveLength(2)
    expect(screen.getByTestId('superbot-composer')).toHaveValue('[文件夹1] [文件1] ')

    view.unmount()
    await waitFor(() => expect(host.hasListener('tauri://drag-drop')).toBe(false))
  })
})

describe('superbot send attachments and user message chips', () => {
  it('allows an empty-text attachment send, carries labels and clears the composer on success', async () => {
    const host = installHost({ pickFiles: ['/tmp/shot.png'], pickFolder: '/tmp/docs' })
    const user = userEvent.setup()
    renderAt()
    const composer = await screen.findByTestId('superbot-composer')

    await user.click(screen.getByTestId('superbot-composer-plus'))
    await user.click(screen.getByTestId('superbot-add-file'))
    await waitFor(() => expect(composer).toHaveValue('[图片1] '))
    await user.click(screen.getByTestId('superbot-composer-plus'))
    await user.click(screen.getByTestId('superbot-add-dir'))
    await waitFor(() => expect(composer).toHaveValue('[图片1] [文件夹1] '))

    await user.clear(composer)
    expect(screen.getByTestId('superbot-send')).toBeEnabled()
    await user.click(screen.getByTestId('superbot-send'))

    await waitFor(() =>
      expect(host.commandCalls()).toContainEqual({
        type: 'send',
        text: '',
        attachments: [
          { kind: 'file', path: '/tmp/shot.png', label: '[图片1]' },
          { kind: 'dir', path: '/tmp/docs', label: '[文件夹1]' },
        ],
      }),
    )
    await waitFor(() => expect(composer).toHaveValue(''))
    expect(screen.queryByTestId('superbot-composer-attachments')).toBeNull()

    const sent = await screen.findByTestId('superbot-message-msg-1')
    const chips = within(sent).getByTestId('superbot-user-attachments-msg-1')
    expect(within(chips).getByTestId('superbot-user-attachment-msg-1-0')).toHaveTextContent('[图片1]')
    expect(within(chips).getByTestId('superbot-user-attachment-msg-1-0')).toHaveTextContent('shot.png')
    expect(within(chips).getByTestId('superbot-user-attachment-msg-1-1')).toHaveTextContent(
      '[文件夹1]',
    )
    expect(within(chips).getByTestId('superbot-user-attachment-msg-1-1')).toHaveTextContent('docs')
  })

  it('keeps the draft and attachments on failure and blocks duplicate sends while pending', async () => {
    let fail = true
    let release: () => void = () => undefined
    const gate = new Promise<void>((resolve) => {
      release = resolve
    })
    const host = installHost({
      pickFiles: ['/tmp/spec.txt'],
      failCommand: (request) => (request.type === 'send' && fail ? 'send refused' : null),
      sendGate: gate,
    })
    const user = userEvent.setup()
    renderAt()
    const composer = await screen.findByTestId('superbot-composer')
    await user.type(composer, '看看 ')
    await user.click(screen.getByTestId('superbot-composer-plus'))
    await user.click(screen.getByTestId('superbot-add-file'))
    await waitFor(() => expect(composer).toHaveValue('看看 [文件1] '))

    const form = screen.getByTestId('superbot-composer-form')
    fireEvent.submit(form)
    fireEvent.submit(form)
    expect(screen.getByTestId('superbot-send')).toBeDisabled()
    expect(host.commandCalls().filter((call) => call.type === 'send')).toHaveLength(1)
    expect(composer).toHaveValue('看看 [文件1] ')
    expect(screen.getByTestId('superbot-composer-attachment-0')).toHaveTextContent('spec.txt')

    await act(async () => {
      release()
    })
    const alert = await screen.findByTestId('superbot-action-error')
    expect(alert).toHaveTextContent('send refused')
    expect(composer).toHaveValue('看看 [文件1] ')
    expect(screen.getByTestId('superbot-composer-attachment-0')).toBeInTheDocument()
    expect(host.commandCalls().filter((call) => call.type === 'send')).toHaveLength(1)

    fail = false
    await user.click(screen.getByTestId('superbot-send'))
    await waitFor(() =>
      expect(host.commandCalls()).toContainEqual({
        type: 'send',
        text: '看看 [文件1] ',
        attachments: [{ kind: 'file', path: '/tmp/spec.txt', label: '[文件1]' }],
      }),
    )
    await waitFor(() => expect(composer).toHaveValue(''))
    expect(screen.queryByTestId('superbot-composer-attachments')).toBeNull()
  })

  it('renders quiet attachment chips on sent user messages and none on legacy messages', async () => {
    installHost({
      snapshot: enabledSnapshot({
        messages: [
          { id: 'legacy', role: 'user', text: '旧消息', at: 1_000 },
          {
            id: 'files-only',
            role: 'user',
            text: '',
            at: 2_000,
            attachments: [
              { kind: 'file', name: 'shot.png', path: '/tmp/shot.png', label: '[图片1]', bytes: 12 },
              { kind: 'dir', name: 'docs', path: '/tmp/docs' },
            ],
          },
          {
            id: 'with-text',
            role: 'user',
            text: '看看 [文件1]',
            at: 3_000,
            attachments: [{ kind: 'file', name: 'spec.txt', path: '/tmp/spec.txt', label: '[文件1]' }],
          },
        ],
      }),
    })
    renderAt()
    const legacy = await screen.findByTestId('superbot-message-legacy')
    expect(legacy).toHaveTextContent('旧消息')
    expect(within(legacy).queryByTestId('superbot-user-attachments-legacy')).toBeNull()

    const filesOnly = screen.getByTestId('superbot-message-files-only')
    const filesChips = within(filesOnly).getByTestId('superbot-user-attachments-files-only')
    const imageChip = within(filesChips).getByTestId('superbot-user-attachment-files-only-0')
    expect(imageChip).toHaveTextContent('[图片1]')
    expect(imageChip).toHaveTextContent('shot.png')
    expect(imageChip).toHaveAttribute('data-kind', 'file')
    const dirChip = within(filesChips).getByTestId('superbot-user-attachment-files-only-1')
    expect(dirChip).toHaveTextContent('docs')
    expect(dirChip).toHaveAttribute('data-kind', 'dir')

    const withText = screen.getByTestId('superbot-message-with-text')
    expect(withText).toHaveTextContent('看看 [文件1]')
    expect(within(withText).getByTestId('superbot-user-attachments-with-text')).toHaveTextContent(
      'spec.txt',
    )
  })
})
