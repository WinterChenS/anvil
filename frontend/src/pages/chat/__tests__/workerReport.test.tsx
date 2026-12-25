import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { cleanup, render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, describe, expect, it } from 'vitest'
import { LanguageProvider } from '../../../i18n/LanguageProvider'
import type { LanguageEnvironment } from '../../../i18n/language'
import { WorkerReport, type WakeReport } from '../ChatPage'

afterEach(() => cleanup())

const environment: LanguageEnvironment = {
  initialLanguage: () => 'zh-CN',
  storage: { load: async () => undefined, save: async () => undefined },
  apply: () => undefined,
}

function wrap(node: React.ReactNode) {
  return render(<LanguageProvider environment={environment}>{node}</LanguageProvider>)
}

function report(overrides: Partial<WakeReport> = {}): WakeReport {
  return {
    id: 'wake-1',
    agent: 'worker',
    task: '检查构建产物',
    status: 'completed',
    text: '构建通过，产物已生成。',
    ...overrides,
  }
}

const CHAT_CSS = readFileSync(resolve(process.cwd(), 'src/pages/chat/chat.css'), 'utf8')
function rule(selector: string): string {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
  const pattern = new RegExp(`${escaped}\\s*\\{([^}]*)\\}`)
  return pattern.exec(CHAT_CSS.replace(/\/\*[\s\S]*?\*\//g, ''))?.[1] ?? ''
}

describe('the background worker report', () => {
  it.each(['completed', 'failed', 'interrupted', 'running'] as const)(
    'starts collapsed for %s and reveals the task and report on click',
    async (status) => {
      const user = userEvent.setup()
      wrap(<WorkerReport report={report({ status, error: '权限被拒绝' })} at="2026-11-15T09:09:00Z" />)
      const card = screen.getByTestId('chat-worker-report')
      expect(card).toHaveAttribute('data-status', status)
      expect(card).toHaveAttribute('data-agent', 'worker')
      expect(card).not.toHaveClass('is-open')
      const head = within(card).getByRole('button', { name: '展开或收起报告' })
      expect(head).toHaveAttribute('aria-expanded', 'false')
      const panelId = head.getAttribute('aria-controls')
      expect(panelId).toBeTruthy()
      expect(screen.queryByTestId('chat-worker-report-body')).toBeNull()
      expect(screen.queryByTestId('chat-worker-report-task')).toBeNull()
      expect(card).not.toHaveTextContent('检查构建产物')
      expect(card).not.toHaveTextContent('构建通过，产物已生成。')

      await user.click(head)
      expect(head).toHaveAttribute('aria-expanded', 'true')
      expect(card).toHaveClass('is-open')
      expect(screen.getByTestId('chat-worker-report-task')).toHaveTextContent('检查构建产物')
      const body = screen.getByTestId('chat-worker-report-body')
      expect(body.parentElement).toBe(screen.getByRole('group'))
      expect(body.parentElement).toHaveAttribute('id', panelId)
      expect(body).toHaveTextContent(status === 'failed' || status === 'interrupted' ? '权限被拒绝' : '构建通过，产物已生成。')

      await user.click(head)
      expect(head).toHaveAttribute('aria-expanded', 'false')
      expect(screen.queryByTestId('chat-worker-report-body')).toBeNull()
    },
  )

  it('shows the empty copy inside the expanded panel', async () => {
    const user = userEvent.setup()
    wrap(<WorkerReport report={report({ text: '' })} at="2026-11-15T09:09:00Z" />)
    expect(screen.queryByTestId('chat-worker-report-body')).toBeNull()
    await user.click(screen.getByRole('button', { name: '展开或收起报告' }))
    expect(screen.getByTestId('chat-worker-report-body')).toHaveTextContent('（没有输出）')
  })

  it('keeps the failed styling and rotates the caret only when open', () => {
    wrap(<WorkerReport report={report({ status: 'failed', error: 'boom' })} at="2026-11-15T09:09:00Z" />)
    const card = screen.getByTestId('chat-worker-report')
    expect(card).toHaveClass('is-failed')
    expect(card.querySelector('.chat-worker-report-caret')).not.toBeNull()
    expect(rule('.chat-worker-report.is-failed')).toMatch(/border-color/)
    expect(rule('.chat-worker-report-head')).toMatch(/border:\s*0/)
    expect(rule('.chat-worker-report-head')).toMatch(/cursor:\s*pointer/)
    expect(rule('.chat-worker-report-caret')).toMatch(/transition:\s*transform/)
    expect(rule('.chat-worker-report.is-open .chat-worker-report-caret')).toMatch(/rotate\(90deg\)/)
    expect(CHAT_CSS).toMatch(/@media \(prefers-reduced-motion: reduce\) \{\s*\.chat-worker-report-caret \{\s*transition: none;/)
  })
})
