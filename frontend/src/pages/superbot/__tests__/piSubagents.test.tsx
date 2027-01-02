import { cleanup, render, screen, within } from '@testing-library/react'
import type { ReactNode } from 'react'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { LanguageProvider } from '../../../i18n/LanguageProvider'
import { translate, type Language, type MessageKey } from '../../../i18n/catalogue'
import { AnviAgentsPanel } from '../AnviPanels'
import SuperbotSidebar from '../SuperbotSidebar'
import {
  emptyAnviUiSnapshot,
  type AnviUiSnapshot,
  type AnviUiSubagent,
} from '../anviClient'
import {
  emptySuperbotContext,
  type SuperbotSnapshot,
  type SuperbotTask,
} from '../client'

const NOW = 1_700_000_000_000

const LANGUAGE_ENVIRONMENT = {
  initialLanguage: () => 'zh-CN' as const,
  storage: {
    load: async () => undefined,
    save: async () => undefined,
  },
  apply: () => undefined,
}

function anviSnapshot(overrides: Partial<AnviUiSnapshot> = {}): AnviUiSnapshot {
  return {
    ...emptyAnviUiSnapshot(),
    generatedAt: NOW,
    initialized: true,
    subagentsAvailable: true,
    ...overrides,
  }
}

function subagent(overrides: Partial<AnviUiSubagent> = {}): AnviUiSubagent {
  return {
    agentId: 'anvi-agent-1',
    role: 'researcher',
    nativeRole: 'scout',
    goalSummary: '调研竞品定价',
    state: 'running',
    runId: 'run-live',
    createdAt: NOW,
    updatedAt: NOW + 150,
    resultSummary: null,
    error: null,
    nativeState: 'running',
    model: 'fixture/deterministic-1',
    progress: null,
    nativeObserved: true,
    ...overrides,
  }
}

function piTask(overrides: Partial<SuperbotTask> = {}): SuperbotTask {
  return {
    id: 'task-pi-1',
    kind: 'subagent',
    title: '整理竞品结论',
    status: 'running',
    detail: '正在读取资料',
    createdAt: NOW,
    ...overrides,
  }
}

function superbotSnapshot(overrides: Partial<SuperbotSnapshot> = {}): SuperbotSnapshot {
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

function directPanelProps() {
  return {
    loading: false,
    error: null,
    language: 'zh-CN' as Language,
    t: (key: MessageKey, params?: Record<string, string | number>) =>
      translate('zh-CN', key, params),
    onRefresh: () => undefined,
  }
}

function sidebarElement(tasks: SuperbotTask[], subagents: AnviUiSubagent[]): ReactNode {
  return (
    <LanguageProvider environment={LANGUAGE_ENVIRONMENT}>
      <MemoryRouter>
        <SuperbotSidebar
          snapshot={superbotSnapshot({ tasks })}
          tab="agents"
          revision={0}
          onCommand={async () => ({ ok: true as const })}
          onTabChange={vi.fn()}
          onCollapse={vi.fn()}
          anvi={{ snapshot: anviSnapshot({ subagents }), loading: false, error: null }}
          onAnviRefresh={vi.fn()}
        />
      </MemoryRouter>
    </LanguageProvider>
  )
}

afterEach(() => {
  cleanup()
})

describe('Pi-native subagent sidebar projection', () => {
  it('renders pi subagent tasks next to legacy rows and updates status and counts on rerender', () => {
    const props = directPanelProps()
    const { rerender } = render(
      <AnviAgentsPanel
        {...props}
        snapshot={anviSnapshot({ subagents: [subagent()] })}
        piTasks={[
          piTask(),
          // The same id already shown as a legacy agent row must not double-count.
          piTask({ id: 'anvi-agent-1', status: 'queued' }),
        ]}
      />,
    )

    const list = screen.getByTestId('superbot-agents-list')
    expect(Array.from(list.children).map((node) => node.getAttribute('data-testid'))).toEqual([
      'superbot-agent-anvi-agent-1',
      'superbot-pi-agent-task-pi-1',
    ])
    expect(screen.getByTestId('superbot-agents-count')).toHaveTextContent('2 个运行中 · 共 2 个')
    expect(screen.getByTestId('superbot-agent-anvi-agent-1')).toHaveAttribute(
      'data-status',
      'running',
    )

    const row = screen.getByTestId('superbot-pi-agent-task-pi-1')
    expect(row).toHaveAttribute('data-status', 'running')
    expect(row).toHaveAttribute('data-active', 'true')
    expect(row).toHaveTextContent('整理竞品结论')
    expect(within(row).getByTestId('superbot-pi-agent-status-task-pi-1')).toHaveTextContent(
      '运行中',
    )
    expect(within(row).getByTestId('superbot-pi-agent-detail-task-pi-1')).toHaveTextContent(
      '正在读取资料',
    )
    const meta = within(row).getByTestId('superbot-pi-agent-meta-task-pi-1')
    expect(meta).toHaveTextContent('子代理')
    expect(meta).toHaveTextContent('更新于')

    rerender(
      <AnviAgentsPanel
        {...props}
        snapshot={anviSnapshot({ subagents: [subagent()] })}
        piTasks={[piTask({ status: 'completed', detail: '已完成调研' })]}
      />,
    )
    expect(screen.getByTestId('superbot-pi-agent-task-pi-1')).toHaveAttribute(
      'data-status',
      'completed',
    )
    expect(screen.getByTestId('superbot-pi-agent-task-pi-1')).toHaveAttribute(
      'data-active',
      'false',
    )
    expect(screen.getByTestId('superbot-pi-agent-status-task-pi-1')).toHaveTextContent('已完成')
    expect(screen.getByTestId('superbot-pi-agent-detail-task-pi-1')).toHaveTextContent(
      '已完成调研',
    )
    expect(screen.getByTestId('superbot-agents-count')).toHaveTextContent('1 个运行中 · 共 2 个')
  })

  it('shows pi tasks when an older host omits subagents and maps remaining statuses', () => {
    const props = directPanelProps()
    const { rerender } = render(
      <AnviAgentsPanel
        {...props}
        snapshot={anviSnapshot({ subagents: [], subagentsAvailable: false })}
        piTasks={[piTask({ status: 'awaiting_approval', detail: '等待确认' })]}
      />,
    )
    expect(screen.queryByTestId('superbot-agents-unavailable')).toBeNull()
    expect(screen.getByTestId('superbot-agents-list')).toBeInTheDocument()
    expect(screen.getByTestId('superbot-pi-agent-task-pi-1')).toHaveAttribute(
      'data-status',
      'pending',
    )
    expect(screen.getByTestId('superbot-pi-agent-task-pi-1')).toHaveAttribute(
      'data-active',
      'true',
    )
    expect(screen.getByTestId('superbot-pi-agent-status-task-pi-1')).toHaveTextContent('排队中')
    expect(screen.getByTestId('superbot-agents-count')).toHaveTextContent('1 个运行中 · 共 1 个')

    // `handoff` is a terminal legacy status; a pi task with it displays completed.
    rerender(
      <AnviAgentsPanel
        {...props}
        snapshot={anviSnapshot({ subagents: [], subagentsAvailable: false })}
        piTasks={[piTask({ status: 'handoff', detail: '' })]}
      />,
    )
    expect(screen.getByTestId('superbot-pi-agent-task-pi-1')).toHaveAttribute(
      'data-status',
      'completed',
    )
    expect(screen.getByTestId('superbot-pi-agent-status-task-pi-1')).toHaveTextContent('已完成')
    expect(screen.queryByTestId('superbot-pi-agent-detail-task-pi-1')).toBeNull()
    expect(screen.getByTestId('superbot-agents-count')).toHaveTextContent('0 个运行中 · 共 1 个')

    // With neither legacy rows nor pi tasks an older host still shows unavailable.
    rerender(
      <AnviAgentsPanel
        {...props}
        snapshot={anviSnapshot({ subagents: [], subagentsAvailable: false })}
        piTasks={[]}
      />,
    )
    expect(screen.getByTestId('superbot-agents-unavailable')).toBeInTheDocument()
  })

  it('includes pi subagent tasks in the agents tab badge and combined total', () => {
    // No legacy subagents at all: a running pi task alone must surface a badge.
    const first = render(sidebarElement([piTask()], []))
    expect(screen.getByTestId('superbot-side-tab-agents-count')).toHaveTextContent('1')
    expect(screen.getByTestId('superbot-side-tab-agents-count')).toHaveAttribute(
      'aria-label',
      '1 个运行中 · 共 1 个',
    )
    first.unmount()

    const { rerender } = render(
      sidebarElement(
        [
          piTask(),
          piTask({ id: 'task-pi-2', status: 'queued' }),
          // A duplicate of the legacy agent id is ignored in both counts.
          piTask({ id: 'anvi-agent-1', status: 'running' }),
          { id: 'task-browser-1', kind: 'browser', title: '打开页面', status: 'running', detail: '' },
        ],
        [subagent()],
      ),
    )
    const badge = screen.getByTestId('superbot-side-tab-agents-count')
    expect(badge).toHaveTextContent('3')
    expect(badge).toHaveAttribute('aria-label', '3 个运行中 · 共 3 个')
    expect(screen.getByTestId('superbot-agents-count')).toHaveTextContent('3 个运行中 · 共 3 个')
    expect(screen.queryByTestId('superbot-pi-agent-task-browser-1')).toBeNull()

    rerender(
      sidebarElement(
        [piTask({ status: 'completed' }), piTask({ id: 'task-pi-2', status: 'failed' })],
        [subagent()],
      ),
    )
    expect(screen.getByTestId('superbot-side-tab-agents-count')).toHaveTextContent('1')
    expect(screen.getByTestId('superbot-side-tab-agents-count')).toHaveAttribute(
      'aria-label',
      '1 个运行中 · 共 3 个',
    )
  })
})
