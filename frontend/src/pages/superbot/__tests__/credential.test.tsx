import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { AppRoutes } from '../../../App'
import type { TauriInternals } from '../../../host/tauri'
import type {
  SuperbotCommand,
  SuperbotCredentialAttachment,
  SuperbotCredentialSubmission,
  SuperbotSnapshot,
} from '../client'
import { emptySuperbotContext, parseSuperbotSnapshot } from '../client'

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

function credentialRequest(
  overrides: Partial<SuperbotCredentialAttachment> = {},
): SuperbotCredentialAttachment {
  return {
    kind: 'credential_request',
    requestId: 'cred-task-1',
    site: 'https://accounts.google.com',
    displaySite: 'accounts.google.com',
    fields: [
      {
        key: 'email',
        type: 'email',
        label: '邮箱',
        placeholder: 'name@example.com',
        required: true,
        secret: false,
      },
      {
        key: 'password',
        type: 'password',
        label: '密码',
        placeholder: '',
        required: true,
        secret: true,
      },
    ],
    createdAt: 1_767_578_400_000,
    resolvedAt: null,
    ...overrides,
  }
}

function taskWith(
  attachment: SuperbotCredentialAttachment,
  overrides: Partial<SuperbotSnapshot['tasks'][number]> = {},
) {
  return {
    id: 'task-1',
    kind: 'browser' as const,
    title: '登录 accounts.google.com',
    status: 'handoff',
    detail: '页面出现密码输入框，需要用户本人登录',
    attachments: [attachment],
    ...overrides,
  }
}

interface HostOptions {
  snapshot?: SuperbotSnapshot
  failCredential?: (submission: SuperbotCredentialSubmission) => string | null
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
    if (command === 'superbot_submit_credential') {
      const submission = args?.request as SuperbotCredentialSubmission
      const failure = options.failCredential?.(submission)
      if (failure) throw new Error(failure)
      const savedAt = 1_767_578_401_000
      const savedFields: string[] = []
      current = clone(current)
      for (const task of current.tasks) {
        for (const attachment of task.attachments ?? []) {
          if (attachment.kind !== 'credential_request') continue
          if (attachment.requestId !== submission.requestId) continue
          for (const field of attachment.fields) {
            if ((submission.values[field.key] ?? '').trim() !== '') savedFields.push(field.key)
          }
          attachment.resolvedAt = savedAt
          attachment.savedAt = savedAt
          attachment.savedFields = savedFields
        }
      }
      return {
        ok: true,
        requestId: submission.requestId,
        site: submission.site,
        savedFields,
        savedAt,
      }
    }
    if (command === 'schedule_overview') {
      return {
        schedules: [],
        runs: [],
        stats: {
          total: 0,
          enabled: 0,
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
  }
}

function renderAt(path = '/superbot') {
  return render(
    <MemoryRouter initialEntries={[path]}>
      <AppRoutes />
    </MemoryRouter>,
  )
}

function credentialCard() {
  return screen.findByTestId('superbot-attachment-credential-task-1-0')
}

async function openModal() {
  const user = userEvent.setup()
  const card = await credentialCard()
  const add = within(card).getByTestId('superbot-attachment-credential-add-task-1-0')
  await user.click(add)
  const modal = await screen.findByTestId('superbot-credential-modal')
  return { user, card, add, modal }
}

beforeEach(() => {
  window.localStorage.clear()
  document.documentElement.lang = 'zh-CN'
  document.title = ''
})

afterEach(() => {
  cleanup()
  vi.restoreAllMocks()
  vi.useRealTimers()
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
})

describe('secure login credential card and dynamic modal', () => {
  it('shows the secure storage card, opens the dynamic modal and saves through the real host command', async () => {
    const spies = [
      vi.spyOn(console, 'log'),
      vi.spyOn(console, 'info'),
      vi.spyOn(console, 'warn'),
      vi.spyOn(console, 'error'),
    ]
    const host = installHost({
      snapshot: snapshot({ tasks: [taskWith(credentialRequest())] }),
    })
    renderAt()
    const card = await credentialCard()
    const { user } = await openModal()
    expect(card).toHaveAttribute('data-kind', 'credential_request')
    expect(card).toHaveAttribute('data-resolved', 'false')
    expect(card).toHaveTextContent('安全存储')
    expect(card).toHaveTextContent('登录 accounts.google.com')
    expect(card.querySelector('.sb-attach-credential-icon')).not.toBeNull()
    const add = within(card).getByTestId('superbot-attachment-credential-add-task-1-0')
    expect(add).toHaveTextContent('添加')
    expect(add).toHaveClass('sb-btn', 'sb-btn-primary')

    const modal = screen.getByTestId('superbot-credential-modal')
    expect(within(modal).getByText('安全凭证存储')).toBeInTheDocument()
    expect(screen.getByTestId('superbot-credential-subtitle')).toHaveTextContent(
      '登录 accounts.google.com',
    )
    expect(screen.getByTestId('superbot-credential-site')).toHaveTextContent('accounts.google.com')
    expect(within(modal).getByText('网站')).toBeInTheDocument()

    const email = screen.getByTestId('superbot-credential-input-email') as HTMLInputElement
    const password = screen.getByTestId('superbot-credential-input-password') as HTMLInputElement
    expect(email).toHaveAttribute('type', 'email')
    expect(password).toHaveAttribute('type', 'password')
    expect(email).toHaveAttribute('autocomplete', 'off')
    expect(password).toHaveAttribute('autocomplete', 'off')
    expect(password).toHaveAttribute('spellcheck', 'false')
    expect(email).toHaveAccessibleName(/邮箱/)
    expect(password).toHaveAccessibleName(/密码/)
    expect(email).toHaveAttribute('placeholder', 'name@example.com')
    const save = screen.getByTestId('superbot-credential-save') as HTMLInputElement
    expect(save).toBeChecked()
    expect(within(modal).getByTestId('superbot-credential-cancel')).toHaveTextContent('取消')
    expect(within(modal).getByTestId('superbot-credential-submit')).toHaveTextContent('输入')

    await user.click(screen.getByTestId('superbot-credential-toggle-password'))
    expect(password).toHaveAttribute('type', 'text')
    expect(screen.getByTestId('superbot-credential-toggle-password')).toHaveAttribute(
      'aria-pressed',
      'true',
    )
    await user.click(screen.getByTestId('superbot-credential-toggle-password'))
    expect(password).toHaveAttribute('type', 'password')

    const secret = 'synthetic-login-pass-42'
    await user.type(email, 'synthetic.user@example.test')
    await user.type(password, secret)
    await user.click(screen.getByTestId('superbot-credential-submit'))

    await waitFor(() => expect(host.commands('superbot_submit_credential')).toHaveLength(1))
    expect(host.argsOf('superbot_submit_credential')).toEqual({
      request: {
        requestId: 'cred-task-1',
        site: 'https://accounts.google.com',
        values: {
          email: 'synthetic.user@example.test',
          password: secret,
        },
        save: true,
      },
    })
    await waitFor(() => {
      const savedCard = screen.getByTestId('superbot-attachment-credential-task-1-0')
      expect(savedCard).toHaveAttribute('data-resolved', 'true')
    })
    expect(screen.queryByTestId('superbot-credential-modal')).not.toBeInTheDocument()
    const savedCard = screen.getByTestId('superbot-attachment-credential-task-1-0')
    const savedButton = within(savedCard).getByTestId(
      'superbot-attachment-credential-add-task-1-0',
    )
    expect(savedButton).toHaveTextContent('已保存')
    expect(savedButton).toBeDisabled()
    expect(savedButton.querySelector('svg')).not.toBeNull()
    expect(document.body.textContent ?? '').not.toContain(secret)
    for (const spy of spies) {
      expect(spy.mock.calls.flat().join(' ')).not.toContain(secret)
    }
    expect(host.commands('superbot_snapshot').length).toBeGreaterThanOrEqual(2)
  })

  it('generates phone, password, otp and optional fields dynamically with inline required validation', async () => {
    const host = installHost({
      snapshot: snapshot({
        tasks: [
          taskWith(
            credentialRequest({
              fields: [
                {
                  key: 'phone',
                  type: 'tel',
                  label: '手机号',
                  placeholder: '请输入手机号',
                  required: true,
                  secret: false,
                },
                {
                  key: 'password',
                  type: 'password',
                  label: '密码',
                  placeholder: '',
                  required: true,
                  secret: true,
                },
                {
                  key: 'otp',
                  type: 'otp',
                  label: '验证码',
                  placeholder: '6 位验证码',
                  required: true,
                  secret: false,
                },
                {
                  key: 'username',
                  type: 'username',
                  label: '用户名（可选）',
                  placeholder: '选填',
                  required: false,
                  secret: false,
                },
              ],
            }),
          ),
        ],
      }),
    })
    renderAt()
    const { user } = await openModal()
    const phone = screen.getByTestId('superbot-credential-input-phone') as HTMLInputElement
    const password = screen.getByTestId('superbot-credential-input-password') as HTMLInputElement
    const otp = screen.getByTestId('superbot-credential-input-otp') as HTMLInputElement
    const username = screen.getByTestId('superbot-credential-input-username') as HTMLInputElement
    expect(phone).toHaveAttribute('type', 'tel')
    expect(phone).toHaveAttribute('inputmode', 'tel')
    expect(password).toHaveAttribute('type', 'password')
    expect(otp).toHaveAttribute('type', 'text')
    expect(otp).toHaveAttribute('inputmode', 'numeric')
    expect(otp).toHaveAttribute('placeholder', '6 位验证码')
    expect(username).toHaveAttribute('type', 'text')
    expect(screen.getByTestId('superbot-credential-input-username').closest('.sb-credential-row')).toHaveTextContent('用户名（可选）')
    expect(screen.queryByTestId('superbot-credential-toggle-phone')).not.toBeInTheDocument()
    expect(screen.getByTestId('superbot-credential-toggle-password')).toBeInTheDocument()

    await user.click(screen.getByTestId('superbot-credential-submit'))
    expect(host.commands('superbot_submit_credential')).toHaveLength(0)
    expect(screen.getByTestId('superbot-credential-field-error-phone')).toHaveTextContent(
      '请填写手机号',
    )
    expect(screen.getByTestId('superbot-credential-field-error-password')).toHaveTextContent(
      '请填写密码',
    )
    expect(screen.getByTestId('superbot-credential-field-error-otp')).toHaveTextContent(
      '请填写验证码',
    )
    expect(screen.queryByTestId('superbot-credential-field-error-username')).not.toBeInTheDocument()
    expect(document.activeElement).toBe(phone)

    await user.type(phone, '13800000000')
    await user.type(password, 'synthetic-pass')
    await user.type(otp, '123456')
    expect(screen.queryByTestId('superbot-credential-field-error-phone')).not.toBeInTheDocument()
    await user.click(screen.getByTestId('superbot-credential-submit'))
    await waitFor(() => expect(host.commands('superbot_submit_credential')).toHaveLength(1))
    expect(host.argsOf('superbot_submit_credential')).toEqual({
      request: {
        requestId: 'cred-task-1',
        site: 'https://accounts.google.com',
        values: {
          phone: '13800000000',
          password: 'synthetic-pass',
          otp: '123456',
          username: '',
        },
        save: true,
      },
    })
    await waitFor(() =>
      expect(screen.getByTestId('superbot-attachment-credential-task-1-0')).toHaveAttribute(
        'data-resolved',
        'true',
      ),
    )
  })

  it('disables submission and explains honestly when secure storage is unchecked', async () => {
    const host = installHost({
      snapshot: snapshot({ tasks: [taskWith(credentialRequest())] }),
    })
    renderAt()
    const { user } = await openModal()
    const save = screen.getByTestId('superbot-credential-save')
    const submit = screen.getByTestId('superbot-credential-submit')
    expect(save).toBeChecked()
    expect(submit).toBeEnabled()

    await user.click(save)
    expect(save).not.toBeChecked()
    expect(submit).toBeDisabled()
    expect(screen.getByTestId('superbot-credential-unchecked')).toHaveTextContent(
      '不会写入任何凭据',
    )
    await user.type(screen.getByTestId('superbot-credential-input-email'), 'user@example.test')
    await user.type(screen.getByTestId('superbot-credential-input-password'), 'synthetic-pass')
    fireEvent.submit(screen.getByTestId('superbot-credential-modal'))
    expect(await screen.findByTestId('superbot-credential-submit-error')).toHaveTextContent(
      '不会写入任何凭据',
    )
    expect(host.commands('superbot_submit_credential')).toHaveLength(0)
    expect(screen.getByTestId('superbot-credential-modal')).toBeInTheDocument()

    await user.click(save)
    expect(save).toBeChecked()
    expect(submit).toBeEnabled()
    expect(screen.queryByTestId('superbot-credential-unchecked')).not.toBeInTheDocument()
  })

  it('keeps host errors inline, preserves the form and never logs or echoes values', async () => {
    const spies = [
      vi.spyOn(console, 'log'),
      vi.spyOn(console, 'info'),
      vi.spyOn(console, 'warn'),
      vi.spyOn(console, 'error'),
    ]
    const host = installHost({
      snapshot: snapshot({ tasks: [taskWith(credentialRequest())] }),
      failCredential: () => 'superbot: 写入凭证失败（store）',
    })
    renderAt()
    const { user } = await openModal()
    const secret = 'synthetic-error-secret-9'
    await user.type(screen.getByTestId('superbot-credential-input-email'), 'user@example.test')
    await user.type(screen.getByTestId('superbot-credential-input-password'), secret)
    await user.click(screen.getByTestId('superbot-credential-submit'))
    const error = await screen.findByTestId('superbot-credential-submit-error')
    expect(error).toHaveTextContent('保存失败')
    expect(error).toHaveTextContent('写入凭证失败')
    expect(error.textContent ?? '').not.toContain(secret)
    expect(screen.getByTestId('superbot-credential-modal')).toBeInTheDocument()
    expect(screen.getByTestId('superbot-credential-input-password')).toHaveValue(secret)
    expect(screen.getByTestId('superbot-attachment-credential-task-1-0')).toHaveAttribute(
      'data-resolved',
      'false',
    )
    expect(host.commands('superbot_submit_credential')).toHaveLength(1)
    expect(screen.getByTestId('superbot-credential-submit')).toBeEnabled()
    for (const spy of spies) {
      expect(spy.mock.calls.flat().join(' ')).not.toContain(secret)
    }
  })

  it('cancels via Escape, backdrop, close and cancel, restores focus and traps Tab', async () => {
    const host = installHost({
      snapshot: snapshot({ tasks: [taskWith(credentialRequest())] }),
    })
    renderAt()
    const first = await openModal()
    await waitFor(() =>
      expect(document.activeElement).toBe(screen.getByTestId('superbot-credential-input-email')),
    )
    expect(
      screen.getByTestId('superbot-credential-input-email').closest('[role="dialog"]'),
    ).not.toBeNull()
    await first.user.keyboard('{Escape}')
    expect(screen.queryByTestId('superbot-credential-modal')).not.toBeInTheDocument()
    expect(document.activeElement).toBe(
      screen.getByTestId('superbot-attachment-credential-add-task-1-0'),
    )

    const second = await openModal()
    await second.user.click(screen.getByTestId('superbot-credential-backdrop'))
    expect(screen.queryByTestId('superbot-credential-modal')).not.toBeInTheDocument()

    const third = await openModal()
    await third.user.click(screen.getByTestId('superbot-credential-cancel'))
    expect(screen.queryByTestId('superbot-credential-modal')).not.toBeInTheDocument()
    expect(document.activeElement).toBe(
      screen.getByTestId('superbot-attachment-credential-add-task-1-0'),
    )

    const fourth = await openModal()
    await fourth.user.click(screen.getByTestId('superbot-credential-close'))
    expect(screen.queryByTestId('superbot-credential-modal')).not.toBeInTheDocument()

    const fifth = await openModal()
    const submit = screen.getByTestId('superbot-credential-submit')
    submit.focus()
    await fifth.user.tab()
    const dialog = screen.getByTestId('superbot-credential-modal')
    expect(dialog.contains(document.activeElement)).toBe(true)
    expect(host.commands('superbot_submit_credential')).toHaveLength(0)
  })

  it('parses credential attachments strictly, ignores unknown kinds and drops stray values', () => {
    const base = snapshot({
      tasks: [
        taskWith(
          credentialRequest({
            resolvedAt: null,
            fields: [
              {
                key: 'password',
                type: 'password',
                label: '密码',
                placeholder: '',
                required: true,
                secret: true,
              },
            ],
          }),
        ),
      ],
    })
    const raw = clone(base) as unknown as Record<string, unknown>
    const tasks = raw.tasks as Array<Record<string, unknown>>
    const attachments = tasks[0].attachments as Array<Record<string, unknown>>
    attachments.push({ kind: 'future_card', title: 'ignore me' })
    attachments[0].values = { password: 'leaked-value' }
    const parsed = parseSuperbotSnapshot(raw)
    const parsedAttachments = parsed.tasks[0].attachments ?? []
    expect(parsedAttachments).toHaveLength(1)
    expect(parsedAttachments[0].kind).toBe('credential_request')
    expect(
      (parsedAttachments[0] as SuperbotCredentialAttachment & { values?: unknown }).values,
    ).toBeUndefined()
    expect((parsedAttachments[0] as SuperbotCredentialAttachment).resolvedAt).toBeNull()

    const withAttachment = (patch: (attachment: Record<string, unknown>) => void) => {
      const next = clone(base) as unknown as Record<string, unknown>
      const nextTasks = next.tasks as Array<Record<string, unknown>>
      const nextAttachments = nextTasks[0].attachments as Array<Record<string, unknown>>
      patch(nextAttachments[0])
      return next
    }
    expect(() => parseSuperbotSnapshot(withAttachment((a) => (a.requestId = '')))).toThrow(
      /requestId/,
    )
    expect(() => parseSuperbotSnapshot(withAttachment((a) => (a.site = '')))).toThrow(/site/)
    expect(() => parseSuperbotSnapshot(withAttachment((a) => (a.fields = [])))).toThrow(/fields/)
    expect(() =>
      parseSuperbotSnapshot(
        withAttachment((a) => {
          const fields = a.fields as Array<Record<string, unknown>>
          fields[0].type = 'biometric'
        }),
      ),
    ).toThrow(/type is not valid/)
    expect(() =>
      parseSuperbotSnapshot(
        withAttachment((a) => {
          const fields = a.fields as Array<Record<string, unknown>>
          fields[0].secret = false
        }),
      ),
    ).toThrow(/must be secret/)
    expect(() =>
      parseSuperbotSnapshot(
        withAttachment((a) => {
          a.fields = [
            {
              key: 'email',
              type: 'email',
              label: '邮箱',
              required: true,
              secret: false,
            },
            {
              key: 'email',
              type: 'email',
              label: '确认邮箱',
              required: true,
              secret: false,
            },
          ]
        }),
      ),
    ).toThrow(/duplicate key/)
  })

  it('renders English copy and keeps credential styles semantic-only', async () => {
    window.localStorage.setItem('anvil.language', 'en-US')
    window.localStorage.setItem('anvil.language.chosen', '1')
    installHost({
      snapshot: snapshot({
        tasks: [
          taskWith(
            credentialRequest({
              displaySite: 'accounts.google.com',
              fields: [
                {
                  key: 'email',
                  type: 'email',
                  label: 'Email',
                  placeholder: 'name@example.com',
                  required: true,
                  secret: false,
                },
                {
                  key: 'password',
                  type: 'password',
                  label: 'Password',
                  placeholder: '',
                  required: true,
                  secret: true,
                },
              ],
            }),
            { title: 'Sign in to accounts.google.com', detail: 'Login required' },
          ),
        ],
      }),
    })
    const user = userEvent.setup()
    renderAt()
    const card = await credentialCard()
    expect(card).toHaveTextContent('Secure storage')
    expect(card).toHaveTextContent('Sign in to accounts.google.com')
    const add = within(card).getByTestId('superbot-attachment-credential-add-task-1-0')
    expect(add).toHaveTextContent('Add')
    await user.click(add)
    const modal = await screen.findByTestId('superbot-credential-modal')
    expect(within(modal).getByText('Secure credential storage')).toBeInTheDocument()
    expect(screen.getByTestId('superbot-credential-subtitle')).toHaveTextContent(
      'Sign in to accounts.google.com',
    )
    expect(within(modal).getByText('Website')).toBeInTheDocument()
    expect(screen.getByTestId('superbot-credential-save').closest('label')).toHaveTextContent(
      'Save to secure credential storage',
    )
    expect(screen.getByTestId('superbot-credential-cancel')).toHaveTextContent('Cancel')
    expect(screen.getByTestId('superbot-credential-submit')).toHaveTextContent('Save')
    const page = screen.getByTestId('superbot-page')
    expect(page.textContent ?? '').not.toMatch(/[\u4e00-\u9fff]/)

    const css = (await import('node:fs')).readFileSync(
      `${process.cwd()}/src/pages/superbot/superbot.css`,
      'utf8',
    )
    for (const selector of [
      '.sb-attach-credential',
      '.sb-attach-credential-icon',
      '.sb-attach-credential-add',
      '.sb-credential-backdrop',
      '.sb-credential-modal',
      '.sb-credential-panel',
      '.sb-credential-toggle',
      '.sb-credential-save',
      '.sb-credential-footer',
    ]) {
      expect(css, selector).toContain(selector)
    }
    expect(css).not.toMatch(/#[0-9a-fA-F]{3,8}\b|\b(?:rgb|rgba|hsl|hsla|oklch|oklab|lab|lch)\(/)
  })
})
