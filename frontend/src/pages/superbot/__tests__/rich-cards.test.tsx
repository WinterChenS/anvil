import { cleanup, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { AppRoutes } from '../../../App'
import type { TauriInternals } from '../../../host/tauri'
import type { SuperbotCommand, SuperbotSnapshot } from '../client'
import { emptySuperbotContext, parseSuperbotSnapshot } from '../client'
import type { ScheduleDraft, ScheduleRecord, ScheduleView } from '../../schedules/client'

function clone<T>(value: T): T {
  return JSON.parse(JSON.stringify(value)) as T
}

function scheduleRecord(overrides: Partial<ScheduleRecord> = {}): ScheduleRecord {
  return {
    id: 'sc-1',
    name: '每日站会提醒',
    cron: '0 9 * * 1-5',
    timeZone: 'Asia/Shanghai',
    utcOffsetMinutes: 480,
    agentId: 'agent-1',
    agentName: 'Anvil',
    runtimeId: 'pi',
    model: 'auto/deepseek-v4.1-flash',
    prompt: '汇总今天的站会要点',
    permission: 'readonly',
    outputTarget: 'session',
    enabled: true,
    lastRunAt: '',
    lastStatus: '',
    lastDurationMs: 0,
    nextRunAt: '2026-01-06T01:00:00Z',
    consecutiveFailures: 0,
    createdAt: '2026-01-01T00:00:00Z',
    updatedAt: '2026-01-01T00:00:00Z',
    ...overrides,
  }
}

function scheduleView(schedules: ScheduleRecord[]): ScheduleView {
  return {
    schedules,
    runs: [],
    stats: {
      total: schedules.length,
      enabled: schedules.filter((row) => row.enabled).length,
      running: 0,
      todayRuns: 0,
      weekRuns: 0,
      weekFailed: 0,
      successRate: null,
      avgDurationMs: null,
      nextRunAt: null,
    },
    trend: [],
  }
}

function taskCard(attachments: NonNullable<SuperbotSnapshot['tasks'][number]['attachments']>, overrides: Partial<SuperbotSnapshot['tasks'][number]> = {}) {
  return {
    id: 'task-1',
    kind: 'action' as const,
    title: '动作 read_session',
    status: 'completed',
    detail: '读取会话产物',
    attachments,
    ...overrides,
  }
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
  schedules?: ScheduleView
  browserUrl?: string
  failBrowser?: () => string | null
  failPathOpen?: (path: string) => string | null
  failPathReveal?: (path: string) => string | null
  imageData?: Record<string, string>
  failImage?: (path: string) => string | null
}

function installHost(options: HostOptions = {}) {
  let current = clone(options.snapshot ?? snapshot())
  let schedules = clone(options.schedules ?? scheduleView([]))
  let saveFailure: string | null = null
  let toggleFailure: string | null = null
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
      const request = args?.request as SuperbotCommand
      if (request.type === 'configure') {
        current = {
          ...current,
          enabled: request.enabled ?? current.enabled,
          proactive: request.proactive ?? current.proactive,
          proactiveAutoReply: request.proactiveAutoReply ?? current.proactiveAutoReply,
          idleMinutes: request.idleMinutes ?? current.idleMinutes,
        }
      }
      return clone(current)
    }
    if (command === 'browser_open_path') {
      const failure = options.failBrowser?.()
      if (failure) throw new Error(failure)
      return options.browserUrl ?? `file://${String(args?.path ?? '')}`
    }
    if (command === 'browser_tabs') return null
    if (command === 'path_open') {
      const path = String(args?.path ?? '')
      const failure = options.failPathOpen?.(path)
      if (failure) throw new Error(failure)
      return null
    }
    if (command === 'path_reveal') {
      const path = String(args?.path ?? '')
      const failure = options.failPathReveal?.(path)
      if (failure) throw new Error(failure)
      return null
    }
    if (command === 'read_image_preview') {
      const path = String(args?.path ?? '')
      if (!path) throw new Error('image path is missing')
      const failure = options.failImage?.(path)
      if (failure) throw new Error(failure)
      return options.imageData?.[path] ?? 'data:image/png;base64,AAAA'
    }
    if (command === 'schedule_overview') {
      return clone(schedules)
    }
    if (command === 'schedule_save') {
      if (saveFailure) throw new Error(saveFailure)
      const draft = args?.draft as ScheduleDraft
      const existing = schedules.schedules.find((row) => row.id === draft.id)
      const saved: ScheduleRecord = {
        ...(existing ?? scheduleRecord({ id: draft.id ?? 'sc-new' })),
        name: draft.name,
        cron: draft.cron,
        timeZone: draft.timeZone,
        utcOffsetMinutes: draft.utcOffsetMinutes,
        agentId: draft.agentId,
        prompt: draft.prompt,
        permission: draft.permission,
        outputTarget: draft.outputTarget,
        channelId: draft.channelId,
        channelPeerKey: draft.channelPeerKey,
        notifyChannelId: draft.notifyChannelId,
        notifyChannelPeerKey: draft.notifyChannelPeerKey,
        enabled: draft.enabled,
        nextRunAt: draft.enabled ? existing?.nextRunAt || '2026-01-07T01:00:00Z' : '',
        updatedAt: '2026-01-06T02:00:00Z',
      }
      schedules = {
        ...schedules,
        schedules: schedules.schedules.some((row) => row.id === saved.id)
          ? schedules.schedules.map((row) => (row.id === saved.id ? saved : row))
          : [...schedules.schedules, saved],
      }
      return clone(saved)
    }
    if (command === 'schedule_toggle') {
      if (toggleFailure) throw new Error(toggleFailure)
      const id = String(args?.id ?? '')
      const enabled = Boolean(args?.enabled)
      const existing = schedules.schedules.find((row) => row.id === id)
      if (!existing) throw new Error(`schedule ${id} does not exist`)
      const saved: ScheduleRecord = {
        ...existing,
        enabled,
        nextRunAt: enabled ? existing.nextRunAt || '2026-01-07T01:00:00Z' : '',
        updatedAt: '2026-01-06T02:00:00Z',
      }
      schedules = {
        ...schedules,
        schedules: schedules.schedules.map((row) => (row.id === id ? saved : row)),
      }
      return clone(saved)
    }
    if (command === 'schedule_calendar') {
      return { month: String(args?.month ?? ''), day: String(args?.day ?? ''), days: [], runs: [] }
    }
    if (command === 'catalog_snapshot') {
      return {
        runtimes: [],
        models: [],
        agents: [],
        skills: [],
        tools: [],
        mcp: [],
        syncs: [],
        adapterFailures: [],
        scannedAt: null,
      }
    }
    if (command === 'get_preferences') return { resolved: 'light', language: 'zh-CN' }
    if (command === 'session_list') return { sessions: [], total: 0 }
    if (command === 'session_projects') return []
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
    commands: (name: string) => calls.filter((call) => call.command === name),
    argsOf: (name: string) => calls.find((call) => call.command === name)?.args,
    listenerCount: (event: string) => (listeners.has(event) ? 1 : 0),
    setSaveFailure: (next: string | null) => {
      saveFailure = next
    },
    setToggleFailure: (next: string | null) => {
      toggleFailure = next
    },
  }
}

function renderAt(path = '/superbot') {
  return render(
    <MemoryRouter initialEntries={[path]}>
      <AppRoutes />
    </MemoryRouter>,
  )
}

beforeEach(() => {
  window.localStorage.clear()
  document.documentElement.lang = 'zh-CN'
  document.title = ''
})

afterEach(() => {
  cleanup()
  vi.useRealTimers()
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
})

describe('rich attachment cards in task bubbles', () => {
  it('expands the scheduled task card inline, saves and toggles through real host commands without navigating', async () => {
    const host = installHost({
      snapshot: snapshot({
        tasks: [
          taskCard([
            {
              kind: 'schedule',
              scheduleId: 'sc-1',
              name: '每日站会提醒',
              cron: '0 9 * * 1-5',
              nextRunAt: '2026-01-06T01:00:00Z',
              detail: 'Asia/Shanghai',
            },
          ]),
        ],
      }),
      schedules: scheduleView([
        scheduleRecord({ id: 'sc-2', name: '周报汇总', cron: '0 18 * * 5' }),
        scheduleRecord({ id: 'sc-1', name: '每日站会提醒', cron: '0 9 * * 1-5' }),
      ]),
    })
    const user = userEvent.setup()
    renderAt()
    const cards = await screen.findByTestId('superbot-task-attachments-task-1')
    expect(screen.queryByTestId('superbot-task-task-1')).toBeNull()
    const card = within(cards).getByTestId('superbot-attachment-schedule-sc-1')
    expect(card).toHaveAttribute('data-kind', 'schedule')
    expect(card).toHaveTextContent('定时任务')
    expect(card).toHaveTextContent('每日站会提醒')
    expect(card).toHaveTextContent('0 9 * * 1-5')
    expect(card).toHaveTextContent('Asia/Shanghai')
    expect(card.querySelector('.sb-attach-schedule-icon')).not.toBeNull()
    expect(card.querySelector('.sb-attach-schedule-badge')).not.toBeNull()
    const viewButton = within(card).getByTestId('superbot-attachment-schedule-view-sc-1')
    expect(viewButton).toHaveTextContent('查看预定任务')
    expect(viewButton).toHaveClass('sb-btn', 'sb-btn-primary')
    expect(viewButton).toHaveAttribute('aria-expanded', 'false')
    await user.click(screen.getByTestId('superbot-sidebar-toggle'))
    await screen.findByTestId('superbot-side-schedules')

    const overviewBefore = host.commands('schedule_overview').length
    await user.click(viewButton)
    expect(screen.queryByTestId('schedules-page')).toBeNull()
    expect(screen.getByTestId('superbot-page')).toBeInTheDocument()
    expect(viewButton).toHaveAttribute('aria-expanded', 'true')
    expect(viewButton).toHaveTextContent('收起预定任务')
    expect(screen.queryByTestId('schedules-page')).toBeNull()
    await waitFor(() => expect(host.commands('schedule_overview').length).toBeGreaterThan(overviewBefore))
    expect(host.argsOf('schedule_overview')).toMatchObject({
      utcOffsetMinutes: -new Date().getTimezoneOffset(),
    })

    const panel = await within(card).findByTestId('superbot-attachment-schedule-panel-sc-1')
    const nameInput = await within(panel).findByTestId('superbot-attachment-schedule-name-sc-1')
    expect(nameInput).toHaveValue('每日站会提醒')
    expect(within(panel).getByTestId('superbot-attachment-schedule-cron-sc-1')).toHaveValue(
      '0 9 * * 1-5',
    )
    expect(within(panel).getByTestId('superbot-attachment-schedule-timezone-sc-1')).toHaveValue(
      'Asia/Shanghai',
    )
    expect(within(panel).getByTestId('superbot-attachment-schedule-prompt-sc-1')).toHaveValue(
      '汇总今天的站会要点',
    )
    expect(within(panel).getByTestId('superbot-attachment-schedule-fact-agent-sc-1')).toHaveTextContent(
      'Anvil · agent-1',
    )
    expect(within(panel).getByTestId('superbot-attachment-schedule-fact-model-sc-1')).toHaveTextContent(
      'pi/auto/deepseek-v4.1-flash',
    )
    expect(within(panel).getByTestId('superbot-attachment-schedule-fact-id-sc-1')).toHaveTextContent(
      'sc-1',
    )
    expect(card).toHaveAttribute('data-enabled', 'true')
    expect(within(card).getByTestId('superbot-attachment-schedule-state-sc-1')).toHaveTextContent(
      '启用中',
    )

    await user.clear(nameInput)
    await user.type(nameInput, '每日站会')
    const cronInput = within(panel).getByTestId('superbot-attachment-schedule-cron-sc-1')
    await user.clear(cronInput)
    await user.type(cronInput, '30 9 * * 1-5')
    const timeZoneInput = within(panel).getByTestId('superbot-attachment-schedule-timezone-sc-1')
    await user.clear(timeZoneInput)
    await user.type(timeZoneInput, 'Asia/Tokyo')
    const promptInput = within(panel).getByTestId('superbot-attachment-schedule-prompt-sc-1')
    await user.clear(promptInput)
    await user.type(promptInput, '汇总今日站会要点')
    await user.click(within(panel).getByTestId('superbot-attachment-schedule-save-sc-1'))

    await waitFor(() => expect(host.commands('schedule_save')).toHaveLength(1))
    expect(host.argsOf('schedule_save')).toMatchObject({
      draft: {
        id: 'sc-1',
        name: '每日站会',
        cron: '30 9 * * 1-5',
        timeZone: 'Asia/Tokyo',
        utcOffsetMinutes: -new Date().getTimezoneOffset(),
        agentId: 'agent-1',
        prompt: '汇总今日站会要点',
        permission: 'readonly',
        outputTarget: 'session',
        channelId: '',
        channelPeerKey: '',
        notifyChannelId: '',
        notifyChannelPeerKey: '',
        enabled: true,
      },
    })
    expect(
      await within(panel).findByTestId('superbot-attachment-schedule-status-sc-1'),
    ).toHaveTextContent('已保存「每日站会」')
    await waitFor(() => expect(card.querySelector('h4')).toHaveTextContent('每日站会'))
    expect(card).toHaveTextContent('30 9 * * 1-5')
    expect(card).toHaveTextContent('Asia/Tokyo')
    await waitFor(() => expect(screen.getByTestId('superbot-schedule-sc-1')).toHaveTextContent('每日站会'))
    expect(screen.getByTestId('superbot-schedule-sc-1')).toHaveTextContent('30 9 * * 1-5')

    const enabled = within(panel).getByTestId('superbot-attachment-schedule-enabled-sc-1')
    expect(enabled).toBeChecked()
    await user.click(enabled)
    await waitFor(() => expect(host.commands('schedule_toggle')).toHaveLength(1))
    expect(host.argsOf('schedule_toggle')).toMatchObject({ id: 'sc-1', enabled: false })
    await waitFor(() => expect(enabled).not.toBeChecked())
    expect(card).toHaveAttribute('data-enabled', 'false')
    await waitFor(() =>
      expect(within(card).getByTestId('superbot-attachment-schedule-state-sc-1')).toHaveTextContent(
        '已暂停',
      ),
    )
    expect(await within(panel).findByTestId('superbot-attachment-schedule-status-sc-1')).toHaveTextContent(
      '已暂停',
    )
    await waitFor(() => expect(screen.queryByTestId('superbot-schedule-sc-1')).toBeNull())

    // Cancel closes without saving and discards the unsaved draft.
    await user.clear(nameInput)
    await user.type(nameInput, '未保存改名')
    await user.click(within(panel).getByTestId('superbot-attachment-schedule-cancel-sc-1'))
    expect(within(card).queryByTestId('superbot-attachment-schedule-panel-sc-1')).toBeNull()
    expect(viewButton).toHaveAttribute('aria-expanded', 'false')
    expect(viewButton).toHaveTextContent('查看预定任务')
    expect(host.commands('schedule_save')).toHaveLength(1)
    expect(card.querySelector('h4')).toHaveTextContent('每日站会')

    // A host rejection stays inline with the draft intact and the panel open.
    await user.click(viewButton)
    const reopened = await within(card).findByTestId('superbot-attachment-schedule-panel-sc-1')
    const reopenedName = await within(reopened).findByTestId('superbot-attachment-schedule-name-sc-1')
    expect(reopenedName).toHaveValue('每日站会')
    host.setSaveFailure('save unavailable')
    await user.clear(reopenedName)
    await user.type(reopenedName, '拒绝改名')
    await user.click(within(reopened).getByTestId('superbot-attachment-schedule-save-sc-1'))
    await waitFor(() =>
      expect(within(reopened).getByTestId('superbot-attachment-schedule-error-sc-1')).toHaveTextContent(
        'save unavailable',
      ),
    )
    expect(within(card).getByTestId('superbot-attachment-schedule-panel-sc-1')).toBeInTheDocument()
    expect(reopenedName).toHaveValue('拒绝改名')
    expect(card.querySelector('h4')).toHaveTextContent('每日站会')
    expect(host.commands('schedule_save')).toHaveLength(2)
    expect(screen.queryByTestId('schedules-page')).toBeNull()
    expect(screen.getByTestId('superbot-page')).toBeInTheDocument()
  })

  it('opens an HTML artifact card in the right browser pane via browser_open_path and surfaces failures', async () => {
    const host = installHost({
      snapshot: snapshot({
        tasks: [
          taskCard([
            {
              kind: 'html',
              name: 'report.html',
              path: '/tmp/anvil-project/out/report.html',
              relative: 'out/report.html',
              ext: 'html',
              typeLabel: 'HTML',
              bytes: 2048,
            },
          ]),
        ],
      }),
      browserUrl: 'file:///tmp/anvil-project/out/report.html',
    })
    const user = userEvent.setup()
    const view = renderAt()
    const cards = await screen.findByTestId('superbot-task-attachments-task-1')
    const card = within(cards).getByTestId('superbot-attachment-html-task-1-0')
    expect(card).toHaveTextContent('HTML')
    expect(card).toHaveTextContent('report.html')
    expect(card).toHaveTextContent('out/report.html')
    expect(card).toHaveTextContent('2.0 KB')
    expect(card.querySelector('.sb-attach-cover-badge')).not.toBeNull()
    await user.click(within(card).getByTestId('superbot-attachment-html-open-task-1-0'))
    await waitFor(() =>
      expect(host.argsOf('browser_open_path')).toMatchObject({
        path: '/tmp/anvil-project/out/report.html',
      }),
    )
    expect(await screen.findByTestId('superbot-browser-pane')).toBeInTheDocument()
    await waitFor(() =>
      expect(screen.getByTestId('chat-browser-url')).toHaveValue(
        'file:///tmp/anvil-project/out/report.html',
      ),
    )
    expect(screen.queryByTestId('superbot-sidebar')).toBeNull()
    view.unmount()

    cleanup()
    delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__

    installHost({
      snapshot: snapshot({
        tasks: [
          taskCard([
            {
              kind: 'html',
              name: 'report.html',
              path: '/tmp/anvil-project/out/report.html',
              ext: 'html',
              typeLabel: 'HTML',
            },
          ]),
        ],
      }),
      failBrowser: () => 'file not found',
    })
    renderAt()
    await screen.findByTestId('superbot-attachment-html-task-1-0')
    await user.click(screen.getByTestId('superbot-attachment-html-open-task-1-0'))
    await waitFor(() =>
      expect(screen.getByTestId('superbot-action-error')).toHaveTextContent('file not found'),
    )
    expect(screen.queryByTestId('superbot-browser-pane')).toBeNull()
  })

  it('groups images horizontally with real previews and opens a real preview modal', async () => {
    const host = installHost({
      snapshot: snapshot({
        tasks: [
          taskCard(
            [
              {
                kind: 'image',
                name: 'chart-a.png',
                path: '/tmp/anvil-project/out/chart-a.png',
                relative: 'out/chart-a.png',
                ext: 'png',
                typeLabel: 'PNG',
                bytes: 120,
              },
              {
                kind: 'image',
                name: 'chart-b.jpg',
                path: '/tmp/anvil-project/out/chart-b.jpg',
                relative: 'out/chart-b.jpg',
                ext: 'jpg',
                typeLabel: 'JPG',
                bytes: 340,
              },
            ],
            { title: '图片产物' },
          ),
        ],
      }),
      imageData: {
        '/tmp/anvil-project/out/chart-a.png': 'data:image/png;base64,AAA',
        '/tmp/anvil-project/out/chart-b.jpg': 'data:image/jpeg;base64,BBB',
      },
    })
    const user = userEvent.setup()
    renderAt()
    const cards = await screen.findByTestId('superbot-task-attachments-task-1')
    const gallery = within(cards).getByTestId('superbot-attachment-images-task-1-0')
    expect(gallery).toHaveTextContent('2 张图片')
    const thumbs = within(gallery).getAllByTestId(/^superbot-attachment-thumb-task-1-/)
    expect(thumbs).toHaveLength(2)
    expect(gallery.querySelector('.sb-attach-gallery-row')).not.toBeNull()
    await waitFor(() =>
      expect(within(gallery).getByRole('img', { name: 'chart-a.png' })).toHaveAttribute(
        'src',
        'data:image/png;base64,AAA',
      ),
    )
    await waitFor(() =>
      expect(within(gallery).getByRole('img', { name: 'chart-b.jpg' })).toHaveAttribute(
        'src',
        'data:image/jpeg;base64,BBB',
      ),
    )
    await user.click(within(gallery).getByTestId('superbot-attachment-thumb-task-1-0'))
    const modal = await screen.findByTestId('superbot-image-preview')
    expect(modal).toHaveAttribute('role', 'dialog')
    await waitFor(() =>
      expect(within(modal).getByRole('img', { name: 'chart-a.png' })).toHaveAttribute(
        'src',
        'data:image/png;base64,AAA',
      ),
    )
    expect(modal).toHaveTextContent('PNG')
    expect(modal).toHaveTextContent('out/chart-a.png')
    await user.click(within(modal).getByTestId('superbot-image-preview-close'))
    expect(screen.queryByTestId('superbot-image-preview')).toBeNull()

    await user.click(within(gallery).getByTestId('superbot-attachment-thumb-task-1-1'))
    const second = await screen.findByTestId('superbot-image-preview')
    await waitFor(() =>
      expect(within(second).getByRole('img', { name: 'chart-b.jpg' })).toHaveAttribute(
        'src',
        'data:image/jpeg;base64,BBB',
      ),
    )
    await user.keyboard('{Escape}')
    expect(screen.queryByTestId('superbot-image-preview')).toBeNull()
    // Each real path is read once: thumbnails and the modal share the cached read.
    const reads = host.commands('read_image_preview').map((call) => call.args?.path)
    expect(reads.filter((path) => path === '/tmp/anvil-project/out/chart-a.png')).toHaveLength(1)
    expect(reads.filter((path) => path === '/tmp/anvil-project/out/chart-b.jpg')).toHaveLength(1)
  })

  it('shows image errors, missing file paths and real open/reveal errors without fake controls', async () => {
    const host = installHost({
      snapshot: snapshot({
        tasks: [
          taskCard([
            {
              kind: 'image',
              name: 'broken.png',
              path: '/tmp/anvil-project/out/broken.png',
              ext: 'png',
              typeLabel: 'PNG',
            },
            {
              kind: 'file',
              name: 'bundle.zip',
              path: '/tmp/anvil-project/out/bundle.zip',
              relative: 'out/bundle.zip',
              ext: 'zip',
              typeLabel: 'ZIP',
              bytes: 2048,
            },
            {
              kind: 'file',
              name: 'report.pdf',
              path: '/tmp/anvil-project/out/report.pdf',
              relative: 'out/report.pdf',
              ext: 'pdf',
              typeLabel: 'PDF',
              bytes: 252 * 1024,
            },
            {
              kind: 'file',
              name: 'ghost.txt',
              path: '',
              ext: 'txt',
              typeLabel: 'TXT',
            },
          ]),
        ],
      }),
      failImage: () => 'not an image',
      failPathOpen: (path) => (path.endsWith('report.pdf') ? 'open failed: missing' : null),
    })
    const user = userEvent.setup()
    renderAt()
    const cards = await screen.findByTestId('superbot-task-attachments-task-1')
    const gallery = within(cards).getByTestId('superbot-attachment-images-task-1-0')
    await waitFor(() => expect(gallery).toHaveTextContent('图片预览失败'))
    await user.click(within(gallery).getByTestId('superbot-attachment-thumb-task-1-0'))
    const modal = await screen.findByTestId('superbot-image-preview')
    await waitFor(() => expect(within(modal).getByRole('alert')).toHaveTextContent('图片预览失败'))
    expect(within(modal).queryByRole('img')).toBeNull()
    await user.click(within(modal).getByTestId('superbot-image-preview-close'))

    const zip = within(cards).getByTestId('superbot-attachment-file-task-1-1')
    expect(zip).toHaveTextContent('bundle.zip')
    expect(zip).toHaveTextContent('ZIP')
    expect(zip).toHaveTextContent('2.0 KB')
    expect(within(zip).getByTestId('superbot-attachment-size-task-1-1')).toHaveTextContent('2.0 KB')
    await user.click(within(zip).getByTestId('superbot-attachment-file-open-task-1-1'))
    await waitFor(() =>
      expect(host.argsOf('path_open')).toMatchObject({
        path: '/tmp/anvil-project/out/bundle.zip',
      }),
    )
    await user.click(within(zip).getByTestId('superbot-attachment-file-reveal-task-1-1'))
    await waitFor(() =>
      expect(host.argsOf('path_reveal')).toMatchObject({
        path: '/tmp/anvil-project/out/bundle.zip',
      }),
    )

    const pdf = within(cards).getByTestId('superbot-attachment-file-task-1-2')
    expect(pdf).toHaveTextContent('PDF')
    expect(pdf).toHaveTextContent('252 KB')
    await user.click(within(pdf).getByTestId('superbot-attachment-file-open-task-1-2'))
    await waitFor(() =>
      expect(screen.getByTestId('superbot-action-error')).toHaveTextContent('open failed'),
    )

    const ghost = within(cards).getByTestId('superbot-attachment-file-task-1-3')
    expect(ghost).toHaveClass('is-missing')
    expect(ghost).toHaveTextContent('文件路径缺失')
    expect(within(ghost).getByTestId('superbot-attachment-file-open-task-1-3')).toBeDisabled()
    expect(within(ghost).getByTestId('superbot-attachment-file-reveal-task-1-3')).toBeDisabled()
    expect(
      host
        .commands('path_open')
        .some((call) => String(call.args?.path ?? '').includes('ghost')),
    ).toBe(false)
  })

  it('keeps unknown attachment kinds forward-compatible while rejecting malformed known kinds', () => {
    const base = snapshot()
    const withTask = (attachments: unknown[]) => ({
      ...base,
      tasks: [{ ...taskCard([]), attachments }],
    })
    const parsed = parseSuperbotSnapshot(
      withTask([
        { kind: 'schedule', scheduleId: 'sc-1', name: '每日站会', cron: '0 9 * * 1-5' },
        {
          kind: 'html',
          name: 'report.html',
          path: '/tmp/report.html',
          ext: 'html',
          typeLabel: 'HTML',
          bytes: 12,
        },
        { kind: 'credential', sessionId: 'cred-1', title: 'Future card' },
      ]),
    )
    expect(parsed.tasks[0].attachments).toHaveLength(2)
    expect(parsed.tasks[0].attachments?.[0]).toMatchObject({ kind: 'schedule', scheduleId: 'sc-1' })
    expect(parsed.tasks[0].attachments?.[1]).toMatchObject({
      kind: 'html',
      path: '/tmp/report.html',
      bytes: 12,
    })

    expect(() => parseSuperbotSnapshot(withTask([{ kind: 'schedule', name: 'x' }]))).toThrow(
      /scheduleId/,
    )
    expect(() =>
      parseSuperbotSnapshot(withTask([{ kind: 'file', name: 'x', typeLabel: 'TXT' }])),
    ).toThrow(/path/)
    expect(() =>
      parseSuperbotSnapshot(
        withTask([
          {
            kind: 'file',
            name: 'x',
            path: '/tmp/x',
            typeLabel: 'TXT',
            bytes: -1,
          },
        ]),
      ),
    ).toThrow(/bytes/)
    expect(() =>
      parseSuperbotSnapshot({ ...base, tasks: [{ ...taskCard([]), attachments: 'nope' }] }),
    ).toThrow(/attachments/)
  })

  it('renders attachment cards in English and keeps semantic-only CSS rules', async () => {
    window.localStorage.setItem('anvil.language', 'en-US')
    window.localStorage.setItem('anvil.language.chosen', '1')
    installHost({
      snapshot: snapshot({
        tasks: [
          taskCard(
            [
              {
                kind: 'schedule',
                scheduleId: 'sc-en',
                name: 'Daily standup',
                cron: '0 9 * * 1-5',
                nextRunAt: '2026-01-06T01:00:00Z',
              },
              {
                kind: 'html',
                name: 'report.html',
                path: '/tmp/anvil-project/out/report.html',
                relative: 'out/report.html',
                ext: 'html',
                typeLabel: 'HTML',
                bytes: 2048,
              },
              {
                kind: 'file',
                name: 'bundle.zip',
                path: '/tmp/anvil-project/out/bundle.zip',
                relative: 'out/bundle.zip',
                ext: 'zip',
                typeLabel: 'ZIP',
                bytes: 2048,
              },
            ],
            { title: 'Action read_session', detail: 'Session artifacts' },
          ),
        ],
      }),
    })
    renderAt()
    const cards = await screen.findByTestId('superbot-task-attachments-task-1')
    expect(within(cards).getByTestId('superbot-attachment-schedule-sc-en')).toHaveTextContent(
      'Scheduled task',
    )
    expect(within(cards).getByTestId('superbot-attachment-schedule-view-sc-en')).toHaveTextContent(
      'View scheduled task',
    )
    expect(within(cards).getByTestId('superbot-attachment-html-task-1-1')).toHaveTextContent(
      'Opens in the right pane',
    )
    expect(within(cards).getByTestId('superbot-attachment-html-open-task-1-1')).toHaveAccessibleName(
      'Open HTML page',
    )
    expect(within(cards).getByTestId('superbot-attachment-file-open-task-1-2')).toHaveTextContent(
      'Open',
    )
    expect(within(cards).getByTestId('superbot-attachment-file-reveal-task-1-2')).toHaveTextContent(
      'Show in folder',
    )
    expect(within(cards).getByTestId('superbot-attachment-download-task-1-2')).toHaveTextContent(
      'Download',
    )
    const page = screen.getByTestId('superbot-page')
    expect(page.textContent ?? '').not.toMatch(/[\u4e00-\u9fff]/)

    const css = (await import('node:fs')).readFileSync(
      `${process.cwd()}/src/pages/superbot/superbot.css`,
      'utf8',
    )
    for (const selector of [
      '.sb-attachments',
      '.sb-attach-schedule',
      '.sb-attach-schedule-panel',
      '.sb-attach-schedule-facts',
      '.sb-attach-schedule-editor',
      '.sb-attach-html-open',
      '.sb-attach-cover',
      '.sb-attach-gallery-row',
      '.sb-attach-thumb',
      '.sb-attach-file',
      '.sb-attach-modal',
    ]) {
      expect(css, selector).toContain(selector)
    }
    expect(css).toContain('@media (prefers-reduced-motion: reduce)')
    expect(css).toMatch(/\.sb-attach-schedule-panel,\s*\.sb-message-user[\s\S]*?animation: none/)
    expect(css).not.toMatch(/#[0-9a-fA-F]{3,8}\b|\b(?:rgb|rgba|hsl|hsla|oklch|oklab|lab|lch)\(/)
  })
})
