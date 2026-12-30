// Message menus, local reactions, reply/copy/download, and the agent-style
// composer stop/send action on /superbot.

import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { AppRoutes } from '../../../App'
import type { TauriInternals } from '../../../host/tauri'
import {
  emptySuperbotContext,
  type SuperbotCommand,
  type SuperbotSnapshot,
} from '../client'
import { SUPERBOT_REACTIONS_KEY } from '../MessageMenu'

function clone<T>(value: T): T {
  return JSON.parse(JSON.stringify(value)) as T
}

function snapshot(overrides: Partial<SuperbotSnapshot> = {}): SuperbotSnapshot {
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

interface HostOptions {
  snapshot?: SuperbotSnapshot
  pickFiles?: string[]
  stopGate?: Promise<void>
  failDownload?: (path: string) => string | null
}

function installHost(options: HostOptions = {}) {
  let current = clone(options.snapshot ?? snapshot())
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
      if (request.type === 'stop' && options.stopGate) await options.stopGate
      if (request.type === 'send') {
        current = {
          ...current,
          messages: [
            ...current.messages,
            {
              id: `msg-${current.messages.length + 1}`,
              role: 'user',
              text: request.text,
              at: Date.now(),
            },
          ],
        }
      }
      return clone(current)
    }
    if (command === 'workspace_pick_files') return clone(options.pickFiles ?? [])
    if (command === 'read_image_preview') return 'data:image/png;base64,AAAA'
    if (command === 'path_download') {
      const path = String(args?.path ?? '')
      const failure = options.failDownload?.(path)
      if (failure) throw new Error(failure)
      const name = path.split('/').pop() ?? 'file'
      return `/Users/reader/Downloads/${name}`
    }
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
    calls,
    commands: (command: string) => calls.filter((call) => call.command === command),
    commandCalls: () =>
      calls
        .filter((call) => call.command === 'superbot_command')
        .map((call) => (call.args?.request ?? {}) as SuperbotCommand),
  }
}

function renderAt() {
  return render(
    <MemoryRouter initialEntries={['/superbot']}>
      <AppRoutes />
    </MemoryRouter>,
  )
}

function selectNodeText(node: Node) {
  const range = document.createRange()
  range.selectNodeContents(node)
  const selection = window.getSelection()!
  selection.removeAllRanges()
  selection.addRange(range)
}

function messageMenuTarget() {
  const at = Date.now()
  return snapshot({
    messages: [
      { id: 'u1', role: 'user', text: '用户原文', at },
      { id: 'a1', role: 'assistant', text: '助手回复原文', at },
      { id: 'f1', role: 'followup', text: '主动跟进提醒', at },
    ],
    tasks: [
      {
        id: 'task-dl',
        kind: 'action',
        title: '生成报告',
        status: 'completed',
        detail: '已生成',
        anchorMessageId: 'a1',
        createdAt: at,
        attachments: [
          {
            kind: 'file',
            name: 'report.pdf',
            path: '/tmp/anvil-project/report.pdf',
            typeLabel: 'PDF',
            bytes: 2048,
          },
          { kind: 'schedule', scheduleId: 'sc-1', name: '每日站会提醒' },
          {
            kind: 'html',
            name: 'page.html',
            path: '/tmp/anvil-project/page.html',
            typeLabel: 'HTML',
            bytes: 512,
          },
          {
            kind: 'image',
            name: 'chart.png',
            path: '/tmp/anvil-project/chart.png',
            typeLabel: 'PNG',
            bytes: 1024,
          },
          {
            kind: 'credential_request',
            requestId: 'req-1',
            site: 'https://accounts.example.test',
            displaySite: 'accounts.example.test',
            fields: [
              { key: 'email', type: 'email', label: '邮箱', required: true, secret: false },
            ],
            createdAt: at,
            resolvedAt: null,
          },
        ],
      },
    ],
  })
}

beforeEach(() => {
  window.localStorage.clear()
  document.documentElement.lang = 'zh-CN'
  document.title = ''
})

afterEach(() => {
  cleanup()
  window.getSelection()?.removeAllRanges()
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
})

describe('superbot message menu', () => {
  it('opens from the more button and right-click with timestamp, actions and no share item', async () => {
    installHost({ snapshot: messageMenuTarget() })
    const user = userEvent.setup()
    renderAt()
    await screen.findByTestId('superbot-message-a1')

    await user.click(screen.getByTestId('superbot-message-more-a1'))
    const menu = await screen.findByTestId('superbot-message-menu')
    expect(menu).toHaveAttribute('role', 'menu')
    expect(within(menu).getByTestId('superbot-menu-time')).toHaveTextContent('今天')
    expect(within(menu).getByTestId('superbot-menu-reply')).toHaveTextContent('回复')
    expect(within(menu).getByTestId('superbot-menu-copy')).toHaveTextContent('复制')
    expect(menu).not.toHaveTextContent('分享')
    // Only file/html/image attachments become download items.
    expect(within(menu).getByTestId('superbot-menu-download-0')).toHaveTextContent('下载 report.pdf')
    expect(within(menu).getByTestId('superbot-menu-download-1')).toHaveTextContent('下载 page.html')
    expect(within(menu).getByTestId('superbot-menu-download-2')).toHaveTextContent('下载 chart.png')
    expect(within(menu).queryByTestId('superbot-menu-download-3')).toBeNull()
    expect(menu).not.toHaveTextContent('每日站会提醒')
    expect(menu).not.toHaveTextContent('accounts.example.test')
    expect(within(menu).getAllByTestId(/^superbot-menu-reaction-\d$/)).toHaveLength(6)
    expect(within(menu).getByTestId('superbot-menu-reaction-more')).toHaveTextContent('+')

    // Escape closes the portal menu.
    await user.keyboard('{Escape}')
    expect(screen.queryByTestId('superbot-message-menu')).toBeNull()

    // Right-click on the bubble opens the same menu at the cursor.
    fireEvent.contextMenu(document.querySelector('.sb-message-assistant .sb-bubble') as HTMLElement, {
      clientX: 140,
      clientY: 160,
    })
    const contextMenu = await screen.findByTestId('superbot-message-menu')
    expect(within(contextMenu).getByTestId('superbot-menu-copy')).toBeInTheDocument()

    // Outside press, scroll, resize and blur all close it.
    fireEvent.mouseDown(document.body)
    await waitFor(() => expect(screen.queryByTestId('superbot-message-menu')).toBeNull())
    await user.click(screen.getByTestId('superbot-message-more-a1'))
    await screen.findByTestId('superbot-message-menu')
    fireEvent.scroll(document)
    await waitFor(() => expect(screen.queryByTestId('superbot-message-menu')).toBeNull())
    await user.click(screen.getByTestId('superbot-message-more-a1'))
    await screen.findByTestId('superbot-message-menu')
    fireEvent(window, new Event('resize'))
    await waitFor(() => expect(screen.queryByTestId('superbot-message-menu')).toBeNull())
    await user.click(screen.getByTestId('superbot-message-more-a1'))
    await screen.findByTestId('superbot-message-menu')
    fireEvent(window, new Event('blur'))
    await waitFor(() => expect(screen.queryByTestId('superbot-message-menu')).toBeNull())

    // The follow-up renders and menus like an assistant reply; the user menu has no reaction row.
    const followupRow = screen.getByTestId('superbot-message-f1')
    expect(followupRow).toHaveClass('sb-message-assistant')
    expect(followupRow.querySelector('.sb-bubble-assistant')).not.toBeNull()
    expect(followupRow.querySelector('.sb-followup-badge')).toBeNull()
    await user.click(screen.getByTestId('superbot-message-more-f1'))
    const followupMenu = await screen.findByTestId('superbot-message-menu')
    expect(within(followupMenu).getByTestId('superbot-menu-reply')).toBeInTheDocument()
    expect(within(followupMenu).getAllByTestId(/^superbot-menu-reaction-\d$/)).toHaveLength(6)
    await user.click(within(followupMenu).getByTestId('superbot-menu-reaction-0'))
    expect(screen.getByTestId('superbot-message-reactions-f1')).toHaveTextContent('👍')
    await user.keyboard('{Escape}')

    await user.click(screen.getByTestId('superbot-message-more-u1'))
    const userMenu = await screen.findByTestId('superbot-message-menu')
    expect(within(userMenu).getByTestId('superbot-menu-copy')).toBeInTheDocument()
    expect(within(userMenu).getByTestId('superbot-menu-reply')).toBeInTheDocument()
    expect(within(userMenu).queryByTestId('superbot-menu-reaction-0')).toBeNull()
    expect(within(userMenu).queryByTestId('superbot-menu-copy-selection')).toBeNull()
    expect(within(userMenu).queryByTestId(/^superbot-menu-download-/)).toBeNull()
  })

  it('offers download for a user message file attachment', async () => {
    const host = installHost({
      snapshot: snapshot({
        messages: [
          {
            id: 'u-file',
            role: 'user',
            text: '',
            at: Date.now(),
            attachments: [
              { kind: 'file', name: 'photo.png', path: '/tmp/anvil-project/photo.png' },
            ],
          },
        ],
      }),
    })
    const user = userEvent.setup()
    renderAt()
    await screen.findByTestId('superbot-message-u-file')
    await user.click(screen.getByTestId('superbot-message-more-u-file'))
    const menu = await screen.findByTestId('superbot-message-menu')
    expect(within(menu).getByTestId('superbot-menu-download-0')).toHaveTextContent('下载 photo.png')
    await user.click(within(menu).getByTestId('superbot-menu-download-0'))
    await waitFor(() =>
      expect(host.commands('path_download')).toContainEqual({
        command: 'path_download',
        args: { path: '/tmp/anvil-project/photo.png' },
      }),
    )
    expect(await screen.findByTestId('superbot-notice')).toHaveTextContent(
      '已保存到 /Users/reader/Downloads/photo.png',
    )
  })

  it('toggles local reactions, expands extras, persists and removes from the badge', async () => {
    installHost({ snapshot: messageMenuTarget() })
    const user = userEvent.setup()
    const view = renderAt()
    await screen.findByTestId('superbot-message-a1')

    await user.click(screen.getByTestId('superbot-message-more-a1'))
    const menu = await screen.findByTestId('superbot-message-menu')
    await user.click(within(menu).getByTestId('superbot-menu-reaction-0'))
    expect(screen.getByTestId('superbot-message-reactions-a1')).toHaveTextContent('👍')
    expect(JSON.parse(window.localStorage.getItem(SUPERBOT_REACTIONS_KEY) ?? '{}')).toEqual({
      a1: ['👍'],
    })
    expect(within(menu).getByTestId('superbot-menu-reaction-0')).toHaveAttribute(
      'aria-pressed',
      'true',
    )

    await user.click(within(menu).getByTestId('superbot-menu-reaction-more'))
    const extras = await screen.findByTestId('superbot-menu-reaction-extras')
    await user.click(within(extras).getByTestId('superbot-menu-reaction-6'))
    expect(screen.getByTestId('superbot-message-reactions-a1')).toHaveTextContent('👀')
    expect(JSON.parse(window.localStorage.getItem(SUPERBOT_REACTIONS_KEY) ?? '{}')).toEqual({
      a1: ['👍', '👀'],
    })
    await user.keyboard('{Escape}')

    // Remount: reactions persist from localStorage without any host call.
    view.unmount()
    installHost({ snapshot: messageMenuTarget() })
    renderAt()
    const badge = await screen.findByTestId('superbot-message-reactions-a1')
    expect(badge).toHaveTextContent('👍')
    expect(badge).toHaveTextContent('👀')
    await user.click(screen.getByTestId('superbot-message-reaction-a1-👍'))
    await waitFor(() => expect(badge).not.toHaveTextContent('👍'))
    expect(JSON.parse(window.localStorage.getItem(SUPERBOT_REACTIONS_KEY) ?? '{}')).toEqual({
      a1: ['👀'],
    })
    await user.click(screen.getByTestId('superbot-message-reaction-a1-👀'))
    await waitFor(() =>
      expect(screen.queryByTestId('superbot-message-reactions-a1')).toBeNull(),
    )
    expect(JSON.parse(window.localStorage.getItem(SUPERBOT_REACTIONS_KEY) ?? '{}')).toEqual({})
  })

  it('sets a reply preview, prepends the quote on send and cancels cleanly', async () => {
    const longText = `长文${'甲'.repeat(200)}`
    installHost({
      snapshot: snapshot({
        messages: [
          { id: 'u1', role: 'user', text: '用户问题', at: Date.now() },
          { id: 'a1', role: 'assistant', text: longText, at: Date.now() },
        ],
      }),
    })
    const user = userEvent.setup()
    renderAt()
    await screen.findByTestId('superbot-message-a1')

    await user.click(screen.getByTestId('superbot-message-more-a1'))
    await user.click(await screen.findByTestId('superbot-menu-reply'))
    const preview = await screen.findByTestId('superbot-reply-preview')
    expect(preview).toHaveTextContent('回复 Anvi')
    const snippet = within(preview).getByText(/^长文甲/).textContent ?? ''
    expect(snippet.length).toBeLessThanOrEqual(160)
    expect(document.activeElement).toBe(screen.getByTestId('superbot-composer'))

    await user.type(screen.getByTestId('superbot-composer'), '我的回复')
    await user.click(screen.getByTestId('superbot-send'))
    await waitFor(() =>
      expect(
        screen.getByTestId('superbot-message-msg-3').querySelector('.sb-message-text'),
      ).toHaveTextContent(`> 回复 Anvi：${snippet}`),
    )
    const sent = screen
      .getByTestId('superbot-message-msg-3')
      .querySelector('.sb-message-text')?.textContent
    expect(sent).toBe(`> 回复 Anvi：${snippet}\n\n我的回复`)
    expect(screen.queryByTestId('superbot-reply-preview')).toBeNull()

    // Cancel a reply on a user message: the preview goes away and no quote is sent.
    await user.click(screen.getByTestId('superbot-message-more-u1'))
    await user.click(await screen.findByTestId('superbot-menu-reply'))
    expect(await screen.findByTestId('superbot-reply-preview')).toHaveTextContent('回复 你')
    await user.click(screen.getByTestId('superbot-reply-cancel'))
    expect(screen.queryByTestId('superbot-reply-preview')).toBeNull()
    await user.type(screen.getByTestId('superbot-composer'), '直接回复')
    await user.click(screen.getByTestId('superbot-send'))
    await waitFor(() =>
      expect(screen.getByTestId('superbot-message-msg-4')).toHaveTextContent('直接回复'),
    )
    expect(screen.getByTestId('superbot-message-msg-4')).not.toHaveTextContent('> 回复')
  })

  it('copies the full message or the selected text and reports success or failure', async () => {
    installHost({ snapshot: messageMenuTarget() })
    const user = userEvent.setup()
    const writeText = vi.fn(async () => undefined)
    Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true })
    renderAt()
    await screen.findByTestId('superbot-message-a1')

    await user.click(screen.getByTestId('superbot-message-more-a1'))
    await user.click(await screen.findByTestId('superbot-menu-copy'))
    await waitFor(() => expect(writeText).toHaveBeenCalledWith('助手回复原文'))
    expect(await screen.findByTestId('superbot-notice')).toHaveTextContent('已复制')

    // Selecting text inside the message adds the copy-selected item.
    const bubble = document.querySelector('.sb-message-assistant .sb-bubble') as HTMLElement
    const textNode = screen.getByTestId('superbot-message-a1').querySelector('.sb-message-text')!
      .firstChild as Text
    selectNodeText(textNode)
    fireEvent.contextMenu(bubble, { clientX: 100, clientY: 120 })
    const menu = await screen.findByTestId('superbot-message-menu')
    await user.click(within(menu).getByTestId('superbot-menu-copy-selection'))
    await waitFor(() => expect(writeText).toHaveBeenCalledWith('助手回复原文'))

    // User message also supports 复制.
    writeText.mockClear()
    await user.click(screen.getByTestId('superbot-message-more-u1'))
    await user.click(await screen.findByTestId('superbot-menu-copy'))
    await waitFor(() => expect(writeText).toHaveBeenCalledWith('用户原文'))

    // Failure notice stays brief and safe.
    writeText.mockRejectedValueOnce(new Error('clipboard denied'))
    Object.defineProperty(document, 'execCommand', {
      value: vi.fn(() => false),
      configurable: true,
    })
    await user.click(screen.getByTestId('superbot-message-more-u1'))
    await user.click(await screen.findByTestId('superbot-menu-copy'))
    await waitFor(() => expect(screen.getByTestId('superbot-notice')).toHaveTextContent('复制失败'))
  })

  it('downloads file-class attachments from the menu and attachment cards via path_download', async () => {
    const host = installHost({
      snapshot: messageMenuTarget(),
      failDownload: (path) => (path.endsWith('chart.png') ? 'permission denied' : null),
    })
    const user = userEvent.setup()
    renderAt()
    await screen.findByTestId('superbot-message-a1')
    // Rich attachment cards are visible without the task debug card.
    expect(screen.queryByTestId('superbot-task-task-dl')).toBeNull()

    await user.click(screen.getByTestId('superbot-message-more-a1'))
    const menu = await screen.findByTestId('superbot-message-menu')
    await user.click(within(menu).getByTestId('superbot-menu-download-0'))
    await waitFor(() =>
      expect(host.commands('path_download')).toContainEqual({
        command: 'path_download',
        args: { path: '/tmp/anvil-project/report.pdf' },
      }),
    )
    expect(await screen.findByTestId('superbot-notice')).toHaveTextContent(
      '已保存到 /Users/reader/Downloads/report.pdf',
    )

    // File, HTML and image cards each have a real download button; schedule and
    // credential cards do not.
    expect(screen.getByTestId('superbot-attachment-download-task-dl-0')).toBeInTheDocument()
    expect(screen.getByTestId('superbot-attachment-download-task-dl-2')).toBeInTheDocument()
    expect(screen.getByTestId('superbot-attachment-download-task-dl-3')).toBeInTheDocument()
    expect(screen.queryByTestId('superbot-attachment-download-task-dl-1')).toBeNull()
    expect(screen.queryByTestId('superbot-attachment-download-task-dl-4')).toBeNull()

    await user.click(screen.getByTestId('superbot-attachment-download-task-dl-2'))
    await waitFor(() =>
      expect(host.commands('path_download')).toContainEqual({
        command: 'path_download',
        args: { path: '/tmp/anvil-project/page.html' },
      }),
    )
    expect(await screen.findByTestId('superbot-notice')).toHaveTextContent(
      '已保存到 /Users/reader/Downloads/page.html',
    )

    await user.click(screen.getByTestId('superbot-attachment-download-task-dl-3'))
    await waitFor(() =>
      expect(screen.getByTestId('superbot-notice')).toHaveTextContent(
        '下载失败：permission denied',
      ),
    )
  })
})

describe('superbot topbar and composer action', () => {
  it('drops the busy pill and stop-all controls while keeping the sidebar toggle', async () => {
    installHost({
      snapshot: snapshot({
        busy: true,
        tasks: [
          {
            id: 't1',
            kind: 'browser',
            title: '查价',
            status: 'running',
            detail: '读取页面',
          },
        ],
      }),
    })
    renderAt()
    const topbar = await screen.findByTestId('superbot-topbar')
    expect(within(topbar).getByTestId('superbot-sidebar-toggle')).toBeInTheDocument()
    expect(screen.queryByTestId('superbot-busy')).toBeNull()
    expect(screen.queryByTestId('superbot-stop-all')).toBeNull()
    expect(screen.queryByText('Anvi 正在工作')).toBeNull()
    expect(screen.queryByText('停止全部任务')).toBeNull()
  })

  it('switches the send button between stop and send for busy drafts and attachments', async () => {
    let releaseStop: () => void = () => undefined
    const stopGate = new Promise<void>((resolve) => {
      releaseStop = resolve
    })
    const host = installHost({
      snapshot: snapshot({ busy: true }),
      stopGate,
      pickFiles: ['/tmp/shot.png'],
    })
    const user = userEvent.setup()
    renderAt()
    const send = await screen.findByTestId('superbot-send')
    expect(send).toHaveAttribute('data-mode', 'stop')
    expect(send).toBeEnabled()
    expect(send).toHaveAccessibleName('停止')
    expect(send.querySelector('svg')).not.toBeNull()

    await user.click(send)
    await waitFor(() => expect(send).toBeDisabled())
    expect(host.commandCalls()).toContainEqual({ type: 'stop' })
    releaseStop()
    await waitFor(() => expect(send).toBeEnabled())

    // Busy + draft sends/queues in send mode instead of stopping.
    await user.type(screen.getByTestId('superbot-composer'), '继续查价')
    expect(send).toHaveAttribute('data-mode', 'send')
    expect(send).toHaveAccessibleName('发送')
    await user.click(send)
    await waitFor(() =>
      expect(host.commandCalls()).toContainEqual({
        type: 'send',
        text: '继续查价',
        attachments: [],
      }),
    )
    await waitFor(() => expect(screen.getByTestId('superbot-composer')).toHaveValue(''))

    // Busy + attachment only also stays in send mode.
    await user.click(screen.getByTestId('superbot-composer-plus'))
    await user.click(screen.getByTestId('superbot-add-file'))
    await waitFor(() => expect(screen.getByTestId('superbot-composer')).toHaveValue('[图片1] '))
    await user.clear(screen.getByTestId('superbot-composer'))
    expect(send).toHaveAttribute('data-mode', 'send')
    await user.click(send)
    await waitFor(() =>
      expect(host.commandCalls()).toContainEqual({
        type: 'send',
        text: '',
        attachments: [{ kind: 'file', path: '/tmp/shot.png', label: '[图片1]' }],
      }),
    )
  })

  it('starts disabled in idle send mode without sending a stop', async () => {
    const host = installHost({ snapshot: snapshot({ busy: false }) })
    renderAt()
    const send = await screen.findByTestId('superbot-send')
    expect(send).toHaveAttribute('data-mode', 'send')
    expect(send).toBeDisabled()
    await act(async () => {
      await Promise.resolve()
    })
    expect(host.commandCalls().filter((call) => call.type === 'stop')).toEqual([])
  })
})
