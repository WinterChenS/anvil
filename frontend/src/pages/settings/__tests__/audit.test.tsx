import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { AppRoutes } from '../../../App'
import type { TauriInternals } from '../../../host/tauri'
import type { AuditReport } from '../../../chat/client'

function renderAt(url: string) {
  return render(
    <MemoryRouter initialEntries={[url]}>
      <AppRoutes />
    </MemoryRouter>,
  )
}

const report: AuditReport = {
  period: '7',
  since: '2026-11-15',
  today: '2026-11-21',
  usage: {
    days: [
      { date: '2026-11-20', input: 1200, output: 400, cached: 100, cost: 0.4, calls: 3 },
      { date: '2026-11-21', input: 300, output: 100, cached: 0, cost: 0.1, calls: 1 },
    ],
    by_model: [{ label: 'claude-sonnet-4', tokens: 2000, calls: 4, cached: 800 }],
    by_agent: [{ label: 'agent-a', tokens: 2000, calls: 4, cached: 800 }],
    totals: {
      tokens: 2000,
      input: 1500,
      output: 500,
      cached: 100,
      cost: 0.5,
      calls: 4,
      tools: 2,
      reported: true,
    },
  },
  traces: [
    {
      id: 'run-abcdefgh',
      session_id: 's1',
      session: '报告会话',
      model: 'claude-sonnet-4',
      agent: 'agent-a',
      steps: 2,
      tokens: 2000,
      started_at: '2026-11-21T10:00:00Z',
      duration_ms: 4200,
      state: 'success',
    },
  ],
  executions: [
    {
      at: '2026-11-21T10:00:01Z',
      action: 'bash',
      subject: 'curl example.com',
      session: '报告会话',
      model: 'claude-sonnet-4',
      ok: true,
      duration_ms: 1200,
    },
  ],
}

beforeEach(() => {
  window.localStorage.clear()
  document.documentElement.lang = 'zh-CN'
})

afterEach(() => {
  cleanup()
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
})

function installHost(
  overrides: Partial<AuditReport> = {},
  auditOrReveal?: ((args?: Record<string, unknown>) => Promise<AuditReport>) | string,
  revealFailureArg = '',
) {
  const audit = typeof auditOrReveal === 'function' ? auditOrReveal : undefined
  const revealFailure = typeof auditOrReveal === 'string' ? auditOrReveal : revealFailureArg
  const calls: Array<{ command: string; args?: Record<string, unknown> }> = []
  const value = { ...report, ...overrides }
  const internals = {
    invoke: async (command: string, args?: Record<string, unknown>) => {
      calls.push({ command, args })
      if (command === 'session_audit') return audit ? audit(args) : value
      if (command === 'session_audit_export') return { path: 'D:/anvil/exports/audit.csv', rows: 1 }
      if (command === 'library_reveal') {
        if (revealFailure) throw new Error(revealFailure)
        return null
      }
      if (command === 'catalog_snapshot' || command === 'catalog_sync_inventory') {
        return { runtimes: [], models: [], skills: [], tools: [], mcp: [], syncs: [], adapterFailures: [], scannedAt: '2026-11-21T00:00:00Z' }
      }
      if (command === 'session_list') return { sessions: [], total: 0 }
      if (command === 'session_projects') return []
      return null
    },
  }
  ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ =
    internals as unknown as TauriInternals
  return calls
}

describe('the observability view reads the real ledger', () => {
  it('shows the ledger totals instead of a "not connected" empty state', async () => {
    const calls = installHost()
    renderAt('/settings#observability')
    await waitFor(() => expect(calls.some((call) => call.command === 'session_audit')).toBe(true))
    const totals = await screen.findByTestId('settings-audit-totals')
    expect(within(totals).getByText('2k')).toBeInTheDocument()
    expect(screen.queryByTestId('settings-usage-empty')).toBeNull()
    expect(screen.getByTestId('settings-audit-by-model').textContent).toContain('claude-sonnet-4')
  })

  it('formats token totals progressively with k, m and b units', async () => {
    installHost({
      ...report,
      usage: {
        ...report.usage,
        days: [{ date: '2026-11-21', input: 1_200_000_000, output: 500_000_000, cached: 250_000_000, cost: 1, calls: 1 }],
        by_model: [{ label: 'claude-sonnet-4', tokens: 1_700_000_000, calls: 1, cached: 250_000_000 }],
        totals: {
          ...report.usage.totals,
          tokens: 1_700_000_000,
          input: 1_200_000_000,
          output: 500_000_000,
          cached: 250_000_000,
        },
      },
    })
    renderAt('/settings#observability')
    const totals = await screen.findByTestId('settings-audit-totals')
    expect(within(totals).getByText('1.7b')).toBeInTheDocument()
    expect(totals.textContent).toContain('输入 1.2b')
    expect(totals.textContent).toContain('输出 500m')
    expect(totals.textContent).toContain('缓存命中 250m')
    expect(screen.getByTestId('settings-audit-by-model').textContent).toContain('1.7b')
    const chart = screen.getByTestId('settings-audit-chart')
    expect(chart).toHaveAttribute('role', 'img')
    const points = chart.querySelectorAll('[data-testid="settings-audit-chart-point"]')
    expect(points).toHaveLength(1)
    const label = points[0].getAttribute('aria-label') ?? ''
    expect(label).toContain('2026-11-21')
    expect(label).toContain('1.7b')
    expect(label).toContain('1.2b')
    expect(label).toContain('500m')
    expect(label).toContain('250m')
    expect(label).toContain('$1.00')
    expect(points[0].querySelector('title')?.textContent).toContain('1.7b')
  })

  it('shows a skeleton while the ledger is loading, then replaces it with data', async () => {
    let resolveAudit: ((value: AuditReport) => void) | undefined
    installHost(
      {},
      () =>
        new Promise<AuditReport>((resolve) => {
          resolveAudit = resolve
        }),
    )
    renderAt('/settings#observability')
    const skeleton = await screen.findByTestId('settings-observability-skeleton')
    expect(skeleton).toHaveAttribute('aria-busy', 'true')
    expect(screen.queryByTestId('settings-audit-totals')).toBeNull()
    expect(screen.queryByTestId('settings-usage-empty')).toBeNull()
    await waitFor(() => expect(resolveAudit).toBeDefined())
    await act(async () => {
      resolveAudit!(report)
    })
    await screen.findByTestId('settings-audit-totals')
    expect(screen.queryByTestId('settings-observability-skeleton')).toBeNull()
  })

  it('shows the skeleton again while a new period is loading', async () => {
    let resolveSecond: ((value: AuditReport) => void) | undefined
    installHost({}, (args) => {
      if (args?.period === '30') {
        return new Promise<AuditReport>((resolve) => {
          resolveSecond = resolve
        })
      }
      return Promise.resolve(report)
    })
    const user = userEvent.setup()
    renderAt('/settings#observability')
    await screen.findByTestId('settings-audit-totals')
    await user.selectOptions(screen.getByTestId('settings-audit-period'), '30')
    const skeleton = await screen.findByTestId('settings-observability-skeleton')
    expect(skeleton).toHaveAttribute('aria-busy', 'true')
    expect(screen.queryByTestId('settings-audit-totals')).toBeNull()
    await waitFor(() => expect(resolveSecond).toBeDefined())
    await act(async () => {
      resolveSecond!({ ...report, period: '30' })
    })
    await screen.findByTestId('settings-audit-totals')
    expect(screen.queryByTestId('settings-observability-skeleton')).toBeNull()
  })

  it('shows a table skeleton on the traces tab while loading', async () => {
    let resolveAudit: ((value: AuditReport) => void) | undefined
    installHost(
      {},
      () =>
        new Promise<AuditReport>((resolve) => {
          resolveAudit = resolve
        }),
    )
    const user = userEvent.setup()
    renderAt('/settings#observability')
    await screen.findByTestId('settings-observability-skeleton')
    await user.click(screen.getByRole('tab', { name: '链路' }))
    expect(screen.getByTestId('settings-observability-skeleton')).toBeInTheDocument()
    expect(screen.queryByTestId('settings-traces')).toBeNull()
    await waitFor(() => expect(resolveAudit).toBeDefined())
    await act(async () => {
      resolveAudit!(report)
    })
    expect(await screen.findByTestId('settings-traces')).toBeInTheDocument()
  })

  it('exposes chart points with data labels and a focus tooltip', async () => {
    installHost()
    renderAt('/settings#observability')
    await screen.findByTestId('settings-audit-totals')
    const chart = screen.getByTestId('settings-audit-chart')
    expect(chart).toHaveAttribute('role', 'img')
    expect(chart.getAttribute('aria-label')).toContain('Token')
    const points = chart.querySelectorAll('[data-testid="settings-audit-chart-point"]')
    expect(points).toHaveLength(2)
    const first = points[0] as SVGElement
    const label = first.getAttribute('aria-label') ?? ''
    expect(label).toContain('2026-11-20')
    expect(label).toContain('1.2k')
    expect(label).toContain('400')
    expect(label).toContain('100')
    expect(label).toContain('$0.40')
    fireEvent.focus(first)
    const tooltip = await screen.findByTestId('settings-audit-chart-tooltip')
    expect(tooltip.textContent).toContain('2026-11-20')
    expect(tooltip.textContent).toContain('1.2k')
    expect(tooltip.textContent).toContain('$0.40')
  })

  it('renders model and bot distributions as donuts with percentages', async () => {
    installHost()
    renderAt('/settings#observability')
    await screen.findByTestId('settings-audit-totals')
    const byModel = screen.getByTestId('settings-audit-by-model')
    expect(byModel.querySelector('svg[role="img"]')).toBeInTheDocument()
    expect(byModel.textContent).toContain('claude-sonnet-4')
    expect(byModel.textContent).toContain('100.0%')
    expect(byModel.textContent).toContain('2k')
    const byAgent = screen.getByTestId('settings-audit-by-agent')
    expect(byAgent.querySelector('svg[role="img"]')).toBeInTheDocument()
    expect(byAgent.textContent).toContain('agent-a')
    expect(byAgent.textContent).toContain('2k')
  })

  it('renders the first 100 execution rows and reveals more on demand', async () => {
    const many = Array.from({ length: 150 }, (_, index) => ({
      at: `2026-11-21T10:${String(Math.floor(index / 60)).padStart(2, '0')}:${String(index % 60).padStart(2, '0')}Z`,
      action: index === 0 ? 'bash' : `tool_${index}`,
      subject: `cmd ${index}`,
      session: 's',
      model: 'claude-sonnet-4',
      ok: true,
      duration_ms: 100 + index,
    }))
    installHost({ ...report, executions: many })
    const user = userEvent.setup()
    renderAt('/settings#observability')
    await screen.findByTestId('settings-audit-totals')
    await user.click(screen.getByRole('tab', { name: '执行' }))
    expect(screen.getAllByTestId('settings-execution-row')).toHaveLength(100)
    const more = screen.getByTestId('settings-executions-show-more')
    expect(more).toHaveTextContent('显示更多')
    await user.click(more)
    expect(screen.getAllByTestId('settings-execution-row')).toHaveLength(150)
    expect(screen.queryByTestId('settings-executions-show-more')).toBeNull()
  })

  it('shows a clear error state when the ledger cannot be read', async () => {
    installHost({}, () => Promise.reject(new Error('ledger locked')))
    renderAt('/settings#observability')
    const empty = await screen.findByTestId('settings-usage-empty')
    expect(empty.textContent).toContain('ledger locked')
    expect(screen.queryByTestId('settings-observability-skeleton')).toBeNull()
  })

  it('re-reads the ledger when the period changes', async () => {
    const calls = installHost()
    const user = userEvent.setup()
    renderAt('/settings#observability')
    await waitFor(() => expect(calls.some((call) => call.command === 'session_audit')).toBe(true))
    await user.selectOptions(screen.getByTestId('settings-audit-period'), '30')
    await waitFor(() =>
      expect(calls.some((call) => call.command === 'session_audit' && call.args?.period === '30')).toBe(true),
    )
  })

  it('renders traces and executions from the ledger', async () => {
    installHost()
    const user = userEvent.setup()
    renderAt('/settings#observability')
    await screen.findByTestId('settings-audit-totals')

    await user.click(screen.getByRole('tab', { name: '链路' }))
    expect(await screen.findByText('报告会话')).toBeInTheDocument()
    expect(screen.getByTestId('settings-traces').textContent).toContain('4.2s')

    await user.click(screen.getByRole('tab', { name: '执行' }))
    const rows = screen.getAllByTestId('settings-execution-row')
    expect(rows).toHaveLength(1)
    expect(rows[0].textContent).toContain('bash')
  })

  it('says "not reported" instead of printing a measured zero', async () => {
    installHost({
      ...report,
      usage: {
        ...report.usage,
        days: [],
        by_model: [],
        by_agent: [],
        totals: { ...report.usage.totals, tokens: 0, input: 0, output: 0, reported: false },
      },
    })
    renderAt('/settings#observability')
    const totals = await screen.findByTestId('settings-audit-totals')
    expect(totals.textContent).toContain('运行时未上报 Token 计数')
    // Tokens and cache hit rate both have no measurement to show.
    expect(within(totals).getAllByText('—')).toHaveLength(2)
  })

  it('exports through the host and reports where the CSV went', async () => {
    const calls = installHost()
    const user = userEvent.setup()
    renderAt('/settings#observability')
    await screen.findByTestId('settings-audit-totals')
    await user.click(screen.getByTestId('settings-audit-export'))
    await waitFor(() =>
      expect(calls.some((call) => call.command === 'session_audit_export')).toBe(true),
    )
    expect(await screen.findByTestId('settings-notice')).toHaveTextContent('audit.csv')
    await user.click(await screen.findByTestId('settings-notice-reveal'))
    await waitFor(() => {
      const reveal = calls.find((call) => call.command === 'library_reveal')
      expect(reveal?.args).toEqual({ path: 'D:/anvil/exports/audit.csv' })
    })
  })

  it('reports when the exported CSV folder cannot be opened', async () => {
    const calls = installHost({}, 'Finder 拒绝访问')
    const user = userEvent.setup()
    renderAt('/settings#observability')
    await screen.findByTestId('settings-audit-totals')
    await user.click(screen.getByTestId('settings-audit-export'))
    await user.click(await screen.findByTestId('settings-notice-reveal'))
    await waitFor(() => expect(calls.some((call) => call.command === 'library_reveal')).toBe(true))
    const failed = await screen.findByTestId('settings-notice')
    expect(failed).toHaveAttribute('data-kind', 'error')
    expect(failed).toHaveAttribute('role', 'alert')
    expect(failed).toHaveTextContent('无法打开文件夹：Finder 拒绝访问')
  })

  it('does not offer the folder action in sample mode', async () => {
    const user = userEvent.setup()
    renderAt('/?sample=settings#observability')
    await user.click(screen.getByTestId('settings-audit-export'))
    expect(screen.getByTestId('settings-notice')).toHaveTextContent('样例模式：CSV 导出未接入')
    expect(screen.queryByTestId('settings-notice-reveal')).toBeNull()
  })
})

describe('the security audit export is real', () => {
  it('passes the chosen range and masking preference to the host', async () => {
    const calls = installHost()
    const user = userEvent.setup()
    renderAt('/settings#security')

    const scope = screen.getByTestId('settings-audit-scope')
    await user.selectOptions(scope, 'month')
    const maskSwitch = screen.getByRole('switch', { name: '敏感参数脱敏' })
    expect(maskSwitch.getAttribute('aria-checked')).toBe('true')
    await user.click(screen.getByTestId('settings-audit-generate'))

    await waitFor(() => {
      const call = calls.find((entry) => entry.command === 'session_audit_export')
      expect(call?.args).toEqual({ period: 'month', mask: true })
    })
    expect(await screen.findByTestId('settings-notice')).toHaveTextContent('已导出 1 条审计记录')
    await user.click(await screen.findByTestId('settings-notice-reveal'))
    await waitFor(() => {
      const reveal = calls.find((entry) => entry.command === 'library_reveal')
      expect(reveal?.args).toEqual({ path: 'D:/anvil/exports/audit.csv' })
    })
  })

  it('does not offer the folder action on the sample security audit export', async () => {
    const user = userEvent.setup()
    renderAt('/?sample=settings#security')
    await user.click(screen.getByTestId('settings-audit-generate'))
    expect(screen.getByTestId('settings-notice')).toHaveTextContent('样例模式：审计日志导出未接入')
    expect(screen.queryByTestId('settings-notice-reveal')).toBeNull()
  })

  it('persists the masking preference across a remount', async () => {
    installHost()
    const user = userEvent.setup()
    const first = renderAt('/settings#security')
    await user.click(screen.getByRole('switch', { name: '敏感参数脱敏' }))
    expect(window.localStorage.getItem('anvil.settings.auditMask')).toBe('0')
    first.unmount()
    cleanup()

    renderAt('/settings#security')
    expect(screen.getByRole('switch', { name: '敏感参数脱敏' }).getAttribute('aria-checked')).toBe('false')
  })
})
