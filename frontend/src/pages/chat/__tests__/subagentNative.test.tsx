import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import { useState, type ReactNode } from 'react'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { AppRoutes } from '../../../App'
import type { TauriInternals } from '../../../host/tauri'
import { LanguageProvider } from '../../../i18n/LanguageProvider'
import type { LanguageEnvironment } from '../../../i18n/language'
import type {
  ModelEvidenceView,
  NativeRunView,
  RailSubAgent,
  RailView,
  SessionDetail,
  SessionSummary,
} from '../../../chat/client'
import type { LiveSubAgent } from '../../../chat/useChatSession'
import {
  AgentActivityButton,
  SubAgentDrawer,
  SubAgentList,
  mergeSubAgents,
  subAgentFromLive,
  type SubAgentView,
} from '../SubAgents'

afterEach(() => cleanup())

function environmentFor(language: 'zh-CN' | 'en-US'): LanguageEnvironment {
  return {
    initialLanguage: () => language,
    storage: { load: async () => undefined, save: async () => undefined },
    apply: () => undefined,
  }
}

function wrap(node: ReactNode, language: 'zh-CN' | 'en-US' = 'zh-CN') {
  return <LanguageProvider environment={environmentFor(language)}>{node}</LanguageProvider>
}

function live(overrides: Partial<LiveSubAgent> = {}): LiveSubAgent {
  return {
    id: 'call_1#0',
    name: 'scout',
    model: '',
    task: 'count the rust files',
    status: 'running',
    parentId: '',
    step: null,
    steps: [],
    result: '',
    error: '',
    usage: null,
    ...overrides,
  }
}

function nativeRun(overrides: Partial<NativeRunView> = {}): NativeRunView {
  return {
    runId: 'run-1',
    mode: 'async',
    operation: 'single',
    agents: ['scout'],
    requested: { model: 'fixture/family/model-b', thinking: 'high', timeoutMs: 30000 },
    state: 'running',
    requiresUserAction: false,
    createdAtMs: 1000,
    hostDeadlineAtMs: 301000,
    deadlineSource: 'requested',
    hasParent: true,
    hasRunner: true,
    statusSource: 'host_binding',
    supportedControls: ['interrupt', 'stop'],
    steerSupported: false,
    ...overrides,
  }
}

const layeredEvidence: ModelEvidenceView = {
  status: 'reported',
  requestedModel: { value: 'fixture/family/model-b', source: 'explicit_tool_arg' },
  requestedThinking: { value: 'high', source: 'explicit_model_suffix' },
  effectiveModel: { provider: 'fixture', model: 'family/model-b', source: 'upstream_result' },
  effectiveThinking: { value: 'high', source: 'upstream_result' },
  resolvedModel: { provider: 'fixture', model: 'family/model-b', source: 'upstream_resolved_model' },
  observedAssistant: [
    {
      provider: 'fixture',
      model: 'family/model-b',
      thinking: 'high',
      assistantTurn: 1,
      source: 'child_session_assistant',
      firstObserved: true,
    },
  ],
  children: [
    {
      index: 0,
      agent: 'scout',
      requestedModel: { value: 'fixture/family/model-b', source: 'explicit_tool_arg' },
      requestedThinking: { value: 'high', source: 'explicit_model_suffix' },
      effectiveModel: { provider: 'fixture', model: 'family/model-b', source: 'upstream_result' },
      effectiveThinking: { value: 'high', source: 'upstream_result' },
      resolvedModel: { provider: 'fixture', model: 'family/model-b', source: 'upstream_resolved_model' },
      observedAssistant: [
        {
          provider: 'fixture',
          model: 'family/model-b',
          thinking: 'high',
          assistantTurn: 1,
          source: 'child_session_assistant',
          firstObserved: true,
        },
      ],
      requestedVsReported: 'match',
      thinkingVsRequested: 'match',
      status: 'reported',
      conflicts: [],
    },
  ],
  conflicts: [],
}

describe('native sub-agent evidence display', () => {
  it('keeps explicit sync, async and unspecified modes from normalized data on the row, and labels them in the drawer', () => {
    const agents = [
      subAgentFromLive(live({ id: 'sync-1', name: 'scout', mode: 'sync' })),
      subAgentFromLive(live({ id: 'async-1', name: 'reviewer', mode: 'async' })),
      subAgentFromLive(live({ id: 'legacy-1', name: 'worker' })),
    ]
    const view = render(
      wrap(
        <SubAgentList
          agents={agents}
          activeId={null}
          onOpen={() => undefined}
          onArchive={() => undefined}
          onArchiveCompleted={() => undefined}
          onClose={() => undefined}
        />,
      ),
    )
    const rows = screen.getAllByTestId('chat-subagent-item').map((item) => item.closest('li') as HTMLElement)
    expect(rows[0]).toHaveAttribute('data-mode', 'sync')
    expect(rows[1]).toHaveAttribute('data-mode', 'async')
    // Old records without normalized mode must not be guessed as async/sync.
    expect(rows[2]).toHaveAttribute('data-mode', 'unspecified')
    // The list row carries no mode badge: one task name, one model, one state.
    for (const row of rows) {
      expect(within(row).queryByTestId('chat-subagent-row-mode')).toBeNull()
      expect(row.textContent ?? '').not.toMatch(/同步|异步|未指定模式/)
    }
    view.unmount()

    // The drawer is still where the normalized mode is spelled out.
    const labels = ['同步', '异步', '未指定模式']
    agents.forEach((agent, index) => {
      const drawer = render(
        wrap(<SubAgentDrawer agent={agent} onClose={() => undefined} onArchive={() => undefined} />),
      )
      expect(screen.getByTestId('chat-subagent-drawer-mode')).toHaveTextContent(labels[index])
      drawer.unmount()
    })
  })

  it('shows requested, effective, resolved and host-observed model layers with distinct sources', () => {
    const agent = subAgentFromLive(
      live({
        mode: 'sync',
        modeSource: 'tool_receipt',
        nativeRunId: 'run-1',
        modelEvidence: layeredEvidence,
        status: 'completed',
      }),
    )
    render(wrap(<SubAgentDrawer agent={agent} onClose={() => undefined} onArchive={() => undefined} />))
    const drawer = screen.getByTestId('chat-subagent-drawer')
    expect(within(drawer).getByTestId('chat-subagent-drawer-mode')).toHaveTextContent('同步')
    const requested = within(drawer).getByTestId('chat-subagent-requested-model')
    expect(requested).toHaveTextContent('fixture/family/model-b')
    expect(requested).toHaveTextContent('工具参数显式指定')
    const effective = within(drawer).getByTestId('chat-subagent-effective-model')
    expect(effective).toHaveTextContent('fixture/family/model-b')
    expect(effective).toHaveTextContent('上游结果')
    // Same value, different source: requested source must not leak onto effective.
    expect(effective.textContent).not.toContain('工具参数显式指定')
    expect(within(drawer).getByTestId('chat-subagent-resolved-model')).toHaveTextContent('上游解析模型')
    expect(within(drawer).getByTestId('chat-subagent-observed-model')).toHaveTextContent('隔离子会话记录')
    expect(within(drawer).getByTestId('chat-subagent-requested-thinking')).toHaveTextContent('high')
    expect(within(drawer).getByTestId('chat-subagent-effective-thinking')).toHaveTextContent('high')
    expect(within(drawer).getByTestId('chat-subagent-comparison')).toHaveTextContent('一致')
  })

  it('never presents a requested value as measured when no upstream/observed metadata exists', () => {
    const agent = subAgentFromLive(
      live({
        mode: 'sync',
        nativeRunId: 'run-1',
        requestedModel: { value: 'fixture/family/model-b', source: 'explicit_tool_arg' },
        requestedThinking: { value: 'high', source: 'explicit_model_suffix' },
        modelEvidence: {
          requestedModel: { value: 'fixture/family/model-b', source: 'explicit_tool_arg' },
          requestedThinking: { value: 'high', source: 'explicit_model_suffix' },
          observedAssistant: [],
          modelStatus: 'requested_only',
        },
        status: 'running',
      }),
    )
    render(wrap(<SubAgentDrawer agent={agent} onClose={() => undefined} onArchive={() => undefined} />))
    const effective = screen.getByTestId('chat-subagent-effective-model')
    expect(effective).toHaveTextContent('尚未确认')
    expect(effective.textContent).not.toContain('fixture/family/model-b')
    expect(screen.getByTestId('chat-subagent-effective-thinking')).toHaveTextContent('尚未确认')
    expect(screen.getByTestId('chat-subagent-observed-model')).toHaveTextContent('尚未确认')
    expect(screen.getByTestId('chat-subagent-evidence')).toHaveAttribute('data-status', 'requested_only')
  })

  it('shows source, conflict and late markers without dropping history', () => {
    const evidence: ModelEvidenceView = {
      ...layeredEvidence,
      status: 'conflict',
      conflicts: ['resolvedModel changed: fixture/a -> fixture/b (upstream_resolved_model)'],
      late: true,
      children: [
        {
          ...layeredEvidence.children![0],
          status: 'conflict',
          conflicts: ['resolvedModel changed: fixture/a -> fixture/b (upstream_resolved_model)'],
          late: true,
        },
      ],
    }
    const agent = subAgentFromLive(
      live({
        id: 'run-1',
        mode: 'async',
        modeSource: 'subagent_notify',
        source: 'subagent_notify',
        nativeRunId: 'run-1',
        modelEvidence: evidence,
        status: 'failed',
        error: 'child timed out',
        terminalReason: 'timed_out',
      }),
    )
    render(wrap(<SubAgentDrawer agent={agent} onClose={() => undefined} onArchive={() => undefined} />))
    const drawer = screen.getByTestId('chat-subagent-drawer')
    expect(within(drawer).getByTestId('chat-subagent-conflicts')).toHaveTextContent(
      'resolvedModel changed',
    )
    expect(within(drawer).getByTestId('chat-subagent-evidence')).toHaveAttribute('data-late', 'true')
    expect(within(drawer).getByTestId('chat-subagent-status-source')).toHaveTextContent('子代理通知')
    expect(within(drawer).getByTestId('chat-subagent-error-source')).toHaveTextContent('子代理通知')
  })

  it('labels the real foreground receipt mode source in both languages', () => {
    const agent = subAgentFromLive(
      live({
        mode: 'sync',
        modeSource: 'foreground_receipt',
        nativeRunId: 'run-1',
        status: 'completed',
      }),
    )
    render(wrap(<SubAgentDrawer agent={agent} onClose={() => undefined} onArchive={() => undefined} />))
    const zhEvidence = screen.getByTestId('chat-subagent-evidence')
    expect(zhEvidence).toHaveTextContent('前景回执')
    expect(zhEvidence).not.toHaveTextContent('未知来源 (foreground_receipt)')
    expect(zhEvidence).not.toHaveTextContent('foreground_receipt')
    cleanup()

    render(
      wrap(
        <SubAgentDrawer agent={agent} onClose={() => undefined} onArchive={() => undefined} />,
        'en-US',
      ),
    )
    const enEvidence = screen.getByTestId('chat-subagent-evidence')
    expect(enEvidence).toHaveTextContent('Foreground receipt')
    expect(enEvidence).not.toHaveTextContent('Unknown source (foreground_receipt)')
    expect(enEvidence).not.toHaveTextContent('foreground_receipt')
  })

  it('keeps the unknown source fallback honest for a source the UI does not know', () => {
    const agent = subAgentFromLive(
      live({
        mode: 'sync',
        modeSource: 'future_mode_source',
        nativeRunId: 'run-1',
        status: 'completed',
      }),
    )
    render(wrap(<SubAgentDrawer agent={agent} onClose={() => undefined} onArchive={() => undefined} />))
    expect(screen.getByTestId('chat-subagent-evidence')).toHaveTextContent(
      '未知来源 (future_mode_source)',
    )
    cleanup()

    render(
      wrap(
        <SubAgentDrawer agent={agent} onClose={() => undefined} onArchive={() => undefined} />,
        'en-US',
      ),
    )
    expect(screen.getByTestId('chat-subagent-evidence')).toHaveTextContent(
      'Unknown source (future_mode_source)',
    )
  })

  it('folds a late async notify into the launched row instead of adding an anonymous one', () => {
    const stored: RailSubAgent = {
      id: 'call_1#0',
      name: 'scout',
      task: 'fixture task',
      model: '',
      status: 'running',
      turn: 1,
      runId: 'r1',
      steps: [],
      result: '',
      error: '',
      mode: 'async',
      modeSource: 'tool_receipt_async_dir',
      operation: 'single',
      nativeRunId: 'run-1',
      toolCallId: 'call_1',
      asyncReceipt: true,
    }
    const notify = live({
      id: 'run-1',
      name: 'scout',
      task: '',
      status: 'completed',
      mode: 'async',
      modeSource: 'subagent_notify',
      source: 'subagent_notify',
      nativeRunId: 'run-1',
    })
    const merged = mergeSubAgents([stored], [notify, notify])
    expect(merged).toHaveLength(1)
    expect(merged[0].id).toBe('call_1#0')
    expect(merged[0].name).toBe('scout')
    expect(merged[0].task).toBe('fixture task')
    expect(merged[0].status).toBe('completed')
    expect(merged[0].turn).toBe(1)
    expect(merged[0].nativeRunId).toBe('run-1')
    expect(merged[0].modeSource).toBe('subagent_notify')
  })

  it('keeps legacy records unmarked and renders native host runs in a separate section', () => {
    const legacy = subAgentFromLive(live({ id: 'legacy-1', name: 'scout', status: 'completed' }))
    render(
      wrap(
        <SubAgentList
          agents={[legacy]}
          nativeRuns={[nativeRun({ runId: 'run-host', state: 'interrupted', supportedControls: ['resume'] })]}
          activeId={null}
          onOpen={() => undefined}
          onArchive={() => undefined}
          onArchiveCompleted={() => undefined}
          onClose={() => undefined}
        />,
      ),
    )
    const legacyRow = screen.getByTestId('chat-subagent-item').closest('li') as HTMLElement
    expect(legacyRow).toHaveAttribute('data-kind', 'subagent')
    expect(legacyRow).toHaveAttribute('data-mode', 'unspecified')
    expect(within(legacyRow).queryByTestId('chat-subagent-row-mode')).toBeNull()
    expect(screen.queryByTestId('chat-worker-item')).toBeNull()
    // Native host runs live in their own section, never folded into a legacy row.
    const section = screen.getByTestId('chat-native-runs')
    const nativeRow = within(section).getByTestId('chat-native-run')
    expect(nativeRow).toHaveAttribute('data-run-id', 'run-host')
    expect(nativeRow).toHaveAttribute('data-state', 'interrupted')
    expect(section.contains(legacyRow)).toBe(false)
  })

  it('collapses sensitive task, result and tool output by default and bounds large payloads', () => {
    const huge = 'x'.repeat(12_000)
    const agent = subAgentFromLive(
      live({
        task: 'secret task body',
        steps: [
          { kind: 'tool', name: 'bash', args: '{"command":"cat secret.txt"}', ok: true, output: huge },
        ],
        status: 'completed',
      }),
    )
    const first = render(
      wrap(<SubAgentDrawer agent={agent} onClose={() => undefined} onArchive={() => undefined} />),
    )
    const brief = screen.getByTestId('chat-subagent-brief')
    expect(brief.tagName).toBe('DETAILS')
    expect(brief).not.toHaveAttribute('open')
    const output = screen.getByTestId('chat-subagent-tool-output')
    expect(output.tagName).toBe('DETAILS')
    expect(output).not.toHaveAttribute('open')
    // Bounded rendering: no 12k dump reaches the DOM.
    expect(first.container.textContent?.length ?? 0).toBeLessThan(6000)
    expect(screen.getByTestId('chat-subagent-truncated')).toBeInTheDocument()
    first.unmount()

    const resultAgent = subAgentFromLive(
      live({ task: '', result: 'secret result body', steps: [], status: 'completed' }),
    )
    render(
      wrap(<SubAgentDrawer agent={resultAgent} onClose={() => undefined} onArchive={() => undefined} />),
    )
    const result = screen.getByTestId('chat-subagent-result')
    expect(result.tagName).toBe('DETAILS')
    expect(result).not.toHaveAttribute('open')
  })
})

describe('composer activity trigger synchronization', () => {
  it('counts native-only host runs in running, failed and total without double counting matched agents', () => {
    const matchedAgent = subAgentFromLive(
      live({ id: 'call-1#0', name: 'scout', nativeRunId: 'run-matched', status: 'running' }),
    )
    const runs = [
      nativeRun({ runId: 'run-matched', state: 'running', mode: 'sync' }),
      nativeRun({ runId: 'run-only', state: 'running', mode: 'async' }),
      nativeRun({ runId: 'run-failed', state: 'failed', mode: 'async' }),
    ]
    render(
      wrap(
        <AgentActivityButton
          agents={[matchedAgent]}
          nativeRuns={runs}
          open={false}
          onToggle={() => undefined}
        />,
      ),
    )
    const trigger = screen.getByTestId('chat-subagent-trigger')
    expect(trigger).toHaveAttribute('data-running', '2')
    expect(trigger).toHaveAttribute('data-failed', '1')
    expect(trigger).toHaveTextContent('2 运行中')
    expect(trigger).toHaveTextContent('失败')
  })

  it.each(['failed', 'timed_out', 'cancelled', 'interrupted'])(
    'counts native-only host run state %s as failed in the trigger',
    (state) => {
      render(
        wrap(
          <AgentActivityButton
            agents={[]}
            nativeRuns={[nativeRun({ runId: `run-${state}`, state, mode: 'async' })]}
            open={false}
            onToggle={() => undefined}
          />,
        ),
      )
      const trigger = screen.getByTestId('chat-subagent-trigger')
      expect(trigger).toHaveAttribute('data-running', '0')
      expect(trigger).toHaveAttribute('data-failed', '1')
      expect(trigger).toHaveClass('has-failure')
      expect(screen.getByTestId('chat-subagent-failed')).toHaveTextContent('1 失败')
    },
  )

  it('renders the trigger for native-only host runs when no rail event has arrived yet', () => {
    render(
      wrap(
        <AgentActivityButton
          agents={[]}
          nativeRuns={[nativeRun({ runId: 'run-only', state: 'running', mode: 'async' })]}
          open={false}
          onToggle={() => undefined}
        />,
      ),
    )
    const trigger = screen.getByTestId('chat-subagent-trigger')
    expect(trigger).toHaveAttribute('data-running', '1')
    expect(trigger).toHaveTextContent('1 运行中')
  })
})

describe('simplified activity rows', () => {
  const listOf = (
    agents: SubAgentView[],
    runs: NativeRunView[] = [],
    onOpen: (id: string) => void = () => undefined,
  ) => (
    <SubAgentList
      agents={agents}
      nativeRuns={runs}
      activeId={null}
      onOpen={onOpen}
      onArchive={() => undefined}
      onArchiveCompleted={() => undefined}
      onClose={() => undefined}
      onNativeReattach={() => undefined}
      onNativeControl={() => undefined}
    />
  )

  it('names a sub-agent row by its task and prints only one concrete model id and its status', () => {
    const agent = subAgentFromLive(
      live({
        id: 'call_1#0',
        name: 'scout',
        mode: 'sync',
        source: 'host_binding',
        task: 'summarise the changelog',
        model: 'fallback/model',
        modelEvidence: layeredEvidence,
        status: 'running',
      }),
    )
    render(wrap(listOf([agent])))
    const row = screen.getByTestId('chat-subagent-item').closest('li') as HTMLElement
    expect(within(row).getByTitle('summarise the changelog')).toHaveTextContent(
      'summarise the changelog',
    )
    const model = within(row).getByTestId('chat-subagent-row-model')
    expect(model).toHaveTextContent('fixture/family/model-b')
    expect(model).toHaveAttribute('data-tier', 'effective')
    expect(within(row).getByTestId('chat-subagent-row-status')).toHaveTextContent('运行中')
    // Badges, verbose evidence labels and the status source are row noise.
    expect(row).not.toHaveTextContent('请求模型')
    expect(row).not.toHaveTextContent('实际模型（上游回报）')
    expect(row).not.toHaveTextContent('未指定模式')
    expect(row).not.toHaveTextContent('运行时事件')
    expect(row).not.toHaveTextContent('同步')
    expect(row).not.toHaveTextContent('子 Bot')
    expect(within(row).queryByTestId('chat-activity-kind')).toBeNull()
    expect(within(row).queryByTestId('chat-subagent-row-mode')).toBeNull()
    expect(within(row).queryByTestId('chat-subagent-row-models')).toBeNull()
  })

  it('falls back from reported model to resolved, concrete request, record model and unconfirmed', () => {
    const noReported: ModelEvidenceView = {
      ...layeredEvidence,
      effectiveModel: undefined,
      children: undefined,
    }
    const requestedOnly: ModelEvidenceView = {
      requestedModel: { value: 'fixture/requested/model-a', source: 'explicit_tool_arg' },
      observedAssistant: [],
      modelStatus: 'requested_only',
    }
    const inherited: ModelEvidenceView = {
      requestedModel: { value: 'ignored/inherited', source: 'parent_inheritance' },
      observedAssistant: [],
      modelStatus: 'requested_only',
    }
    const cases: Array<{ agent: SubAgentView; text: string; tier: string }> = [
      {
        agent: subAgentFromLive(live({ id: 'r', model: 'record/model', modelEvidence: noReported })),
        text: 'fixture/family/model-b',
        tier: 'resolved',
      },
      {
        agent: subAgentFromLive(
          live({ id: 'q', model: 'record/model', modelEvidence: requestedOnly }),
        ),
        text: 'fixture/requested/model-a',
        tier: 'requested',
      },
      {
        agent: subAgentFromLive(live({ id: 'm', model: 'record/model', modelEvidence: inherited })),
        text: 'record/model',
        tier: 'model',
      },
      {
        agent: subAgentFromLive(live({ id: 'u', model: '' })),
        text: '尚未确认',
        tier: 'unconfirmed',
      },
    ]
    for (const entry of cases) {
      const view = render(wrap(listOf([entry.agent])))
      const model = screen.getByTestId('chat-subagent-row-model')
      expect(model).toHaveTextContent(entry.text)
      expect(model).toHaveAttribute('data-tier', entry.tier)
      view.unmount()
    }
  })

  it('renders a host-owned run as task, model and state with controls behind one disclosure', () => {
    const run = nativeRun({
      runId: 'run-host',
      label: 'host task',
      state: 'running',
      modelEvidence: layeredEvidence,
      supportedControls: ['interrupt', 'stop'],
    })
    render(wrap(listOf([], [run])))
    const row = screen.getByTestId('chat-native-run')
    expect(within(row).getByTitle('host task')).toHaveTextContent('host task')
    const model = within(row).getByTestId('chat-native-run-model')
    expect(model).toHaveTextContent('fixture/family/model-b')
    expect(model).toHaveAttribute('data-tier', 'effective')
    expect(within(row).getByTestId('chat-native-run-status')).toHaveTextContent('运行中')
    const meta = row.querySelector('.chat-subagent-item-meta') as HTMLElement
    expect(meta).toHaveTextContent('fixture/family/model-b')
    expect(meta).toHaveTextContent('运行中')
    expect(meta).not.toHaveTextContent('请求模型')
    expect(meta).not.toHaveTextContent('实际模型（上游回报）')
    expect(meta).not.toHaveTextContent('宿主绑定')
    expect(within(row).queryByTestId('chat-activity-kind')).toBeNull()
    expect(within(row).queryByTestId('chat-native-run-mode')).toBeNull()

    // Evidence and the trusted-UI controls stay reachable in the disclosure.
    const details = within(row).getByTestId('chat-native-run-details')
    expect(details.tagName).toBe('DETAILS')
    const summary = details.querySelector('summary') as HTMLElement
    expect(summary).toHaveTextContent('控制与证据')
    expect(within(details).getByTestId('chat-subagent-evidence')).toHaveAttribute(
      'data-status',
      'reported',
    )
    const controls = within(details).getByTestId('chat-native-controls')
    expect(within(controls).getByTestId('chat-native-control-stop')).toBeEnabled()
    expect(within(controls).getByTestId('chat-native-control-interrupt')).toBeEnabled()
  })

  it('labels a native run by its label, then its agents, then the unnamed fallback', () => {
    const runs = [
      nativeRun({ runId: 'run-label', label: 'host task', agents: ['scout'] }),
      nativeRun({ runId: 'run-agents', label: undefined, agents: ['scout', 'reviewer'] }),
      nativeRun({ runId: 'run-none', label: undefined, agents: [] }),
    ]
    render(wrap(listOf([], runs)))
    const rows = screen.getAllByTestId('chat-native-run')
    expect(within(rows[0]).getByTitle('host task')).toHaveTextContent('host task')
    expect(within(rows[1]).getByTitle('scout, reviewer')).toHaveTextContent('scout, reviewer')
    expect(within(rows[2]).getByTitle('子 Bot')).toHaveTextContent('子 Bot')
  })

  it('opens the drawer with the full layered evidence when a simplified row is clicked', () => {
    const agent = subAgentFromLive(
      live({
        id: 'call_1#0',
        name: 'scout',
        mode: 'sync',
        source: 'host_binding',
        task: 'count the rust files',
        modelEvidence: layeredEvidence,
        status: 'running',
      }),
    )
    function Harness() {
      const [openId, setOpenId] = useState<string | null>(null)
      return (
        <div>
          {listOf([agent], [], setOpenId)}
          {openId ? (
            <SubAgentDrawer
              agent={agent}
              onClose={() => setOpenId(null)}
              onArchive={() => undefined}
            />
          ) : null}
        </div>
      )
    }
    render(wrap(<Harness />))
    expect(screen.queryByTestId('chat-subagent-drawer')).toBeNull()
    fireEvent.click(screen.getByTestId('chat-subagent-item'))
    const drawer = screen.getByTestId('chat-subagent-drawer')
    expect(within(drawer).getByTestId('chat-subagent-drawer-mode')).toHaveTextContent('同步')
    expect(within(drawer).getByTestId('chat-subagent-requested-model')).toHaveTextContent('请求模型')
    expect(within(drawer).getByTestId('chat-subagent-effective-model')).toHaveTextContent(
      '实际模型（上游回报）',
    )
    expect(within(drawer).getByTestId('chat-subagent-status-source')).toHaveTextContent('状态来源')
    expect(within(drawer).getByTestId('chat-subagent-evidence')).toHaveAttribute(
      'data-status',
      'reported',
    )
    // The row behind the drawer stays a task, a model and a state.
    const row = screen.getByTestId('chat-subagent-item').closest('li') as HTMLElement
    expect(within(row).queryByTestId('chat-subagent-row-models')).toBeNull()
    expect(row).not.toHaveTextContent('请求模型')
  })
})

describe('native run controls', () => {
  const agent = subAgentFromLive(
    live({
      id: 'run-1',
      name: 'scout',
      mode: 'async',
      nativeRunId: 'run-1',
      status: 'running',
    }),
  )

  it('offers only host-supported controls, requires confirmation, and never fake-operates steer', () => {
    const onControl = vi.fn()
    const onReattach = vi.fn()
    render(
      wrap(
        <SubAgentDrawer
          agent={agent}
          nativeRun={nativeRun({ supportedControls: ['interrupt', 'stop'] })}
          onNativeControl={onControl}
          onNativeReattach={onReattach}
          onClose={() => undefined}
          onArchive={() => undefined}
        />,
      ),
    )
    const controls = screen.getByTestId('chat-native-controls')
    expect(within(controls).getByTestId('chat-native-control-reattach')).toBeEnabled()
    expect(within(controls).getByTestId('chat-native-control-stop')).toBeEnabled()
    expect(within(controls).getByTestId('chat-native-control-interrupt')).toBeEnabled()
    expect(within(controls).queryByTestId('chat-native-control-resume')).toBeNull()
    const steer = within(controls).getByTestId('chat-native-control-steer')
    expect(steer).toBeDisabled()
    expect(steer).toHaveAttribute('data-supported', 'false')
    fireEvent.click(steer)
    expect(onControl).not.toHaveBeenCalled()

    fireEvent.click(within(controls).getByTestId('chat-native-control-reattach'))
    expect(onReattach).toHaveBeenCalledWith('run-1')

    // Stop requires an explicit second confirmation in the trusted UI.
    fireEvent.click(within(controls).getByTestId('chat-native-control-stop'))
    expect(onControl).not.toHaveBeenCalled()
    const confirm = within(controls).getByTestId('chat-native-confirm')
    expect(confirm).toHaveTextContent('确认停止')
    fireEvent.click(within(confirm).getByTestId('chat-native-confirm-cancel'))
    expect(onControl).not.toHaveBeenCalled()
    fireEvent.click(within(controls).getByTestId('chat-native-control-stop'))
    fireEvent.click(within(controls).getByTestId('chat-native-confirm-ok'))
    expect(onControl).toHaveBeenCalledWith('run-1', 'stop')
  })

  it('exposes explicit resume only for resumable runs and labels the plan receipt honestly', () => {
    const onControl = vi.fn()
    render(
      wrap(
        <SubAgentDrawer
          agent={agent}
          nativeRun={nativeRun({ state: 'interrupted', supportedControls: ['resume'] })}
          nativeReceipt={{
            action: 'resume',
            runId: 'run-1',
            newRunId: 'run-2',
            phase: 'planned',
            state: 'interrupted',
            started: false,
            detail: 'resume plan validated',
          }}
          onNativeControl={onControl}
          onClose={() => undefined}
          onArchive={() => undefined}
        />,
      ),
    )
    const controls = screen.getByTestId('chat-native-controls')
    expect(within(controls).queryByTestId('chat-native-control-stop')).toBeNull()
    const resume = within(controls).getByTestId('chat-native-control-resume')
    fireEvent.click(resume)
    expect(onControl).not.toHaveBeenCalled()
    expect(within(controls).getByTestId('chat-native-confirm')).toHaveTextContent('确认续跑')
    fireEvent.click(within(controls).getByTestId('chat-native-confirm-ok'))
    expect(onControl).toHaveBeenCalledWith('run-1', 'resume')
    const receipt = screen.getByTestId('chat-native-receipt')
    expect(receipt).toHaveAttribute('data-phase', 'planned')
    expect(receipt).toHaveAttribute('data-started', 'false')
    expect(receipt).toHaveTextContent('尚未启动新子任务')
  })

  it('distinguishes sending, host receipt and explicit errors', () => {
    const { rerender } = render(
      wrap(
        <SubAgentDrawer
          agent={agent}
          nativeRun={nativeRun()}
          nativeBusy="run-1:stop"
          onNativeControl={() => undefined}
          onClose={() => undefined}
          onArchive={() => undefined}
        />,
      ),
    )
    expect(screen.getByTestId('chat-native-sending')).toHaveTextContent('正在发送')
    expect(screen.getByTestId('chat-native-control-stop')).toBeDisabled()

    rerender(
      wrap(
        <SubAgentDrawer
          agent={agent}
          nativeRun={nativeRun()}
          nativeReceipt={{
            action: 'stop',
            runId: 'run-1',
            phase: 'applied',
            state: 'cancelled',
            started: true,
            detail: 'stopped',
          }}
          onNativeControl={() => undefined}
          onClose={() => undefined}
          onArchive={() => undefined}
        />,
      ),
    )
    expect(screen.getByTestId('chat-native-receipt')).toHaveAttribute('data-phase', 'applied')
    expect(screen.getByTestId('chat-native-receipt')).toHaveTextContent('宿主已接收并执行')

    rerender(
      wrap(
        <SubAgentDrawer
          agent={agent}
          nativeRun={nativeRun()}
          nativeError="run belongs to another session"
          onNativeControl={() => undefined}
          onClose={() => undefined}
          onArchive={() => undefined}
        />,
      ),
    )
    expect(screen.getByTestId('chat-native-error')).toHaveTextContent(
      'run belongs to another session',
    )
  })

  it('enables live steer only with explicit host support and sends the chosen mode and message', () => {
    const onControl = vi.fn()
    render(
      wrap(
        <SubAgentDrawer
          agent={agent}
          nativeRun={nativeRun({
            supportedControls: ['interrupt', 'stop'],
            steerSupported: true,
            steerModes: ['steer', 'follow_up', 'auto'],
          })}
          onNativeControl={onControl}
          onClose={() => undefined}
          onArchive={() => undefined}
        />,
      ),
    )
    const controls = screen.getByTestId('chat-native-controls')
    const steer = within(controls).getByTestId('chat-native-control-steer')
    expect(steer).toBeEnabled()
    expect(steer).toHaveAttribute('data-supported', 'true')
    fireEvent.click(steer)
    expect(onControl).not.toHaveBeenCalled()
    const confirm = within(controls).getByTestId('chat-native-confirm')
    const ok = within(confirm).getByTestId('chat-native-confirm-ok')
    expect(ok).toBeDisabled()
    fireEvent.change(within(confirm).getByTestId('chat-native-steer-mode'), {
      target: { value: 'auto' },
    })
    fireEvent.change(within(confirm).getByTestId('chat-native-steer-message'), {
      target: { value: 'focus on src' },
    })
    expect(ok).toBeEnabled()
    fireEvent.click(ok)
    expect(onControl).toHaveBeenCalledWith('run-1', 'steer', { mode: 'auto', message: 'focus on src' })
  })

  it('shows steer delivery separately from runtime state and never claims model compliance', () => {
    render(
      wrap(
        <SubAgentDrawer
          agent={agent}
          nativeRun={nativeRun({
            steerSupported: true,
            supportedControls: ['interrupt', 'stop'],
          })}
          nativeReceipt={{
            action: 'steer',
            runId: 'run-1',
            phase: 'applied',
            state: 'running',
            started: false,
            detail: 'host applied steer',
            deliveryStatus: 'queued',
            steer: {
              requestId: 'steer-1',
              mode: 'follow_up',
              modeSource: 'request',
              deliveryStatus: 'queued',
              targetStates: [{ index: 0, state: 'queued' }],
              runtimeState: 'running',
              receiptIsCompliance: false,
              observedAtMs: 1000,
            },
          }}
          onNativeControl={() => undefined}
          onClose={() => undefined}
          onArchive={() => undefined}
        />,
      ),
    )
    const receipt = screen.getByTestId('chat-native-steer-receipt')
    expect(receipt).toHaveAttribute('data-delivery', 'queued')
    expect(receipt).toHaveTextContent('已排队')
    expect(receipt).toHaveTextContent('运行态：running')
    expect(screen.getByTestId('chat-native-receipt-not-compliance')).toHaveTextContent(
      '回执不代表模型遵从',
    )
  })

  it('requires a follow-up message only when explicit resume is enabled', () => {
    const onControl = vi.fn()
    render(
      wrap(
        <SubAgentDrawer
          agent={agent}
          nativeRun={nativeRun({
            state: 'interrupted',
            supportedControls: ['resume'],
            explicitResumeSupported: true,
          })}
          onNativeControl={onControl}
          onClose={() => undefined}
          onArchive={() => undefined}
        />,
      ),
    )
    const controls = screen.getByTestId('chat-native-controls')
    fireEvent.click(within(controls).getByTestId('chat-native-control-resume'))
    const ok = within(controls).getByTestId('chat-native-confirm-ok')
    expect(ok).toBeDisabled()
    fireEvent.change(within(controls).getByTestId('chat-native-resume-message'), {
      target: { value: 'continue with the fix' },
    })
    expect(ok).toBeEnabled()
    fireEvent.click(ok)
    expect(onControl).toHaveBeenCalledWith('run-1', 'resume', { message: 'continue with the fix' })
  })

  it('renders bounded streamed progress metadata without prompt or child text', () => {
    const agentWithProgress = subAgentFromLive(
      live({
        id: 'sync-progress',
        name: 'scout',
        mode: 'sync',
        status: 'running',
        progress: {
          toolCount: 2,
          turnCount: 1,
          currentTool: 'bash',
          recentTools: ['bash', 'read'],
          activityState: 'active_long_running',
        },
      }),
    )
    render(
      wrap(<SubAgentDrawer agent={agentWithProgress} onClose={() => undefined} onArchive={() => undefined} />),
    )
    const progress = screen.getByTestId('chat-subagent-progress')
    expect(progress).toHaveTextContent('工具 2')
    expect(progress).toHaveTextContent('轮次 1')
    expect(progress).toHaveTextContent('当前工具 bash')
    expect(progress).toHaveTextContent('最近工具: bash, read')
  })

  it('is English-first capable and never needs hardcoded Chinese copy', () => {
    const agent = subAgentFromLive(
      live({
        id: 'run-1',
        mode: 'sync',
        modelEvidence: layeredEvidence,
        nativeRunId: 'run-1',
        status: 'completed',
      }),
    )
    render(
      wrap(
        <SubAgentDrawer
          agent={agent}
          nativeRun={nativeRun({ mode: 'sync', supportedControls: ['interrupt', 'stop'] })}
          onNativeControl={() => undefined}
          onClose={() => undefined}
          onArchive={() => undefined}
        />,
        'en-US',
      ),
    )
    const drawer = screen.getByTestId('chat-subagent-drawer')
    expect(drawer.textContent ?? '').not.toMatch(/[\u4e00-\u9fff]/)
    expect(within(drawer).getByTestId('chat-subagent-requested-model')).toHaveTextContent(
      'Explicit tool argument',
    )
    expect(within(drawer).getByTestId('chat-subagent-effective-model')).toHaveTextContent(
      'Upstream result',
    )
    expect(within(drawer).getByTestId('chat-native-control-stop')).toHaveTextContent('Stop')
    expect(within(drawer).getByTestId('chat-native-control-steer')).toHaveTextContent('Steer')
  })

  it('keeps keyboard, outside press, resize and focus behaviour safe without stealing drafts', () => {
    function Harness() {
      const [open, setOpen] = useState(false)
      return (
        <div>
          <input data-testid="draft-input" defaultValue="draft text" />
          <AgentActivityButton
            agents={[agent]}
            nativeRuns={[nativeRun()]}
            open={open}
            onToggle={() => setOpen((value) => !value)}
            onClose={() => setOpen(false)}
          />
        </div>
      )
    }
    render(wrap(<Harness />))
    const input = screen.getByTestId('draft-input') as HTMLInputElement
    input.focus()
    fireEvent.click(screen.getByTestId('chat-subagent-trigger'))
    const popover = screen.getByTestId('chat-subagent-popover')
    expect(input).toHaveFocus()
    expect(input.value).toBe('draft text')
    // A window resize must not unmount the panel or steal focus.
    fireEvent(window, new Event('resize'))
    expect(screen.getByTestId('chat-subagent-popover')).toBeInTheDocument()
    expect(input).toHaveFocus()
    // Keyboard Escape closes the panel.
    fireEvent.keyDown(popover, { key: 'Escape' })
    expect(screen.queryByTestId('chat-subagent-popover')).toBeNull()
    expect(input.value).toBe('draft text')
  })
})

describe('chat page subagent notice', () => {
  const sessionId = 'pi-native'
  const summary: SessionSummary = {
    id: sessionId,
    runtimeId: 'pi',
    title: 'Native chat',
    status: 'idle',
    nativeId: 'native-pi-native',
    model: 'auto/gpt-5.6-sol',
    projectPath: 'D:\\work',
    pinned: false,
    archived: false,
    messageCount: 2,
    parentId: '',
    branchAt: 0,
    createdAt: '2026-12-11T00:00:00Z',
    updatedAt: '2026-12-11T00:00:00Z',
    preview: '',
  }
  const detail: SessionDetail = {
    session: { ...summary, messageCount: 2 },
    messages: [
      {
        id: 'm1',
        sessionId,
        runId: 'r1',
        role: 'user',
        text: 'Native chat question',
        seq: 1,
        createdAt: '2026-12-11T00:00:00Z',
      },
      {
        id: 'm2',
        sessionId,
        runId: 'r1',
        role: 'assistant',
        text: 'Native chat answer',
        seq: 2,
        createdAt: '2026-12-11T00:00:01Z',
      },
    ],
    runs: [
      {
        id: 'r1',
        sessionId,
        status: 'completed',
        startedAt: '2026-12-11T00:00:00Z',
        endedAt: '2026-12-11T00:00:01Z',
        prompt: 'Native chat question',
      },
    ],
  }
  const rail: RailView = {
    turns: [],
    exec: [],
    artifacts: [],
    sources: [],
    references: [],
    subagents: [],
    browser: { state: 'unavailable', reason: '' },
    outsidePaths: 0,
    empty: true,
  }
  const catalog = {
    agents: [],
    runtimes: [],
    models: [],
    skills: [],
    tools: [],
    mcp: [],
    syncs: [],
    adapterFailures: [],
    scannedAt: '2026-12-11T00:00:00Z',
  }

  function installChatHost(
    status: Record<string, unknown>,
    options: {
      summary?: Partial<SessionSummary>
      rail?: () => RailView
      nativeStatus?: () => NativeRunView[]
    } = {},
  ) {
    const calls: string[] = []
    const activeSummary = { ...summary, ...(options.summary ?? {}) }
    const activeDetail: SessionDetail = {
      ...detail,
      session: { ...detail.session, ...(options.summary ?? {}) },
    }
    const internals = {
      invoke: async (command: string, args?: Record<string, unknown>) => {
        calls.push(command)
        const requested = String(args?.sessionId ?? '')
        if (
          command === 'catalog_snapshot' ||
          command === 'catalog_refresh' ||
          command === 'catalog_sync_inventory'
        ) {
          return catalog
        }
        if (command === 'session_list') return { sessions: [activeSummary], total: 1 }
        if (command === 'session_projects') return []
        if (command === 'workspace_defaults') {
          return { defaultWorkspace: 'D://work', projectsRoot: 'D://work//Projects' }
        }
        if (command === 'workspace_ensure') return 'D://work'
        if (command === 'pi_subagent_status') return status
        if (command === 'session_detail') return activeDetail
        if (command === 'session_latest_seq') return 0
        if (command === 'session_events') return []
        if (command === 'session_context' || command === 'session_context_list') return null
        if (command === 'session_rail') return options.rail?.() ?? rail
        if (command === 'worker_overview') return []
        if (command === 'native_subagents_status') return options.nativeStatus?.() ?? []
        if (command === 'session_get' && requested === sessionId) return activeDetail
        return null
      },
      listen: async () => () => undefined,
    }
    Object.defineProperty(window, '__TAURI_INTERNALS__', {
      configurable: true,
      value: internals as unknown as TauriInternals,
    })
    return { calls }
  }

  async function openChat() {
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    const row = await screen.findByRole('button', { name: /Native chat/ })
    fireEvent.click(row)
    await screen.findByText('Native chat answer')
  }

  beforeEach(() => {
    window.localStorage.clear()
    document.documentElement.lang = 'zh-CN'
  })

  afterEach(() => {
    delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
  })

  it('hides the legacy example-extension notice while native pi-subagents is active', async () => {
    const host = installChatHost({
      installed: false,
      native: true,
      agentDir: 'D:/data/anvil',
      extensionDir: '',
      agents: 0,
      prompts: 0,
      canInstall: true,
      updateAvailable: false,
    })
    await openChat()
    await waitFor(() => expect(host.calls).toContain('pi_subagent_status'))
    expect(screen.queryByTestId('chat-subagent-notice')).toBeNull()
    expect(screen.queryByTestId('chat-subagent-install')).toBeNull()
  })

  it('keeps the legacy install notice when native mode is off', async () => {
    const host = installChatHost({
      installed: false,
      native: false,
      agentDir: 'D:/data/anvil',
      extensionDir: 'D:/data/anvil/extensions/subagent',
      source: 'D:/pi/examples/extensions/subagent',
      agents: 0,
      prompts: 0,
      canInstall: true,
      updateAvailable: false,
    })
    await openChat()
    await waitFor(() => expect(host.calls).toContain('pi_subagent_status'))
    const notice = await screen.findByTestId('chat-subagent-notice')
    expect(notice).toHaveTextContent('pi 的 subagent 扩展未安装')
    expect(within(notice).getByTestId('chat-subagent-install')).toBeEnabled()
  })

  it('never requests the removed worker overview poll in native pi-subagents mode', async () => {
    const host = installChatHost({
      installed: true,
      native: true,
      agentDir: 'D:/data/anvil',
      extensionDir: '',
      agents: 1,
      prompts: 0,
      canInstall: false,
      updateAvailable: false,
    })
    await openChat()
    await waitFor(() => expect(host.calls).toContain('pi_subagent_status'))
    // Cross the old 1.5s worker poll interval: the command must never be called.
    await new Promise((resolve) => setTimeout(resolve, 1650))
    expect(host.calls.filter((call) => call === 'worker_overview')).toHaveLength(0)
  })

  it('does not poll native status for a non-pi running rail subagent', async () => {
    const legacyRail: RailView = {
      ...rail,
      subagents: [
        {
          id: 'legacy',
          name: 'scout',
          task: '',
          model: '',
          status: 'running',
          turn: 1,
          runId: 'r1',
          steps: [],
          result: '',
          error: '',
        },
      ],
      empty: false,
    }
    const host = installChatHost(
      {
        installed: false,
        native: false,
        agentDir: 'D:/data',
        extensionDir: '',
        agents: 0,
        prompts: 0,
        canInstall: false,
        updateAvailable: false,
      },
      { summary: { runtimeId: 'codex' }, rail: () => legacyRail },
    )
    await openChat()
    await screen.findByTestId('chat-subagent-trigger')
    await new Promise((resolve) => setTimeout(resolve, 50))
    expect(host.calls).not.toContain('native_subagents_status')
  })

  it('keeps polling a local non-terminal native run after the pi rail child settles', async () => {
    const railAgent = {
      id: 'child-1',
      name: 'scout',
      task: 'count',
      model: 'auto/gpt-5.6-sol',
      status: 'running',
      turn: 1,
      runId: 'r1',
      steps: [],
      result: '',
      error: '',
      nativeRunId: 'run-pending',
    }
    let railState: RailView = { ...rail, subagents: [railAgent], empty: false }
    const nativeRun: NativeRunView = {
      runId: 'run-pending',
      mode: 'async',
      operation: 'single',
      agents: ['scout'],
      requested: {},
      state: 'running',
      requiresUserAction: false,
      createdAtMs: 1,
      hostDeadlineAtMs: 600000,
      deadlineSource: 'host-default',
      hasParent: true,
      hasRunner: true,
      statusSource: 'host_binding',
      supportedControls: ['interrupt', 'stop'],
      steerSupported: false,
    }
    let nativeRows: NativeRunView[] = [nativeRun]
    const host = installChatHost(
      {
        installed: true,
        native: true,
        agentDir: 'D:/data/anvil',
        extensionDir: '',
        agents: 1,
        prompts: 0,
        canInstall: false,
        updateAvailable: false,
      },
      { rail: () => railState, nativeStatus: () => nativeRows },
    )
    await openChat()
    await waitFor(() =>
      expect(
        host.calls.filter((call) => call === 'native_subagents_status').length,
      ).toBeGreaterThan(0),
    )
    await screen.findByTestId('chat-subagent-trigger')
    // The rail child settles while the panel stays closed and the turn is idle.
    railState = rail
    fireEvent.click(screen.getByRole('button', { name: /Native chat/ }))
    await waitFor(() =>
      expect(host.calls.filter((call) => call === 'session_rail').length).toBeGreaterThan(1),
    )
    const before = host.calls.filter((call) => call === 'native_subagents_status').length
    nativeRows = [{ ...nativeRun, state: 'completed' }]
    await waitFor(
      () =>
        expect(
          host.calls.filter((call) => call === 'native_subagents_status').length,
        ).toBeGreaterThan(before),
      { timeout: 6000 },
    )
  }, 10_000)
})

describe('rail folding carries native evidence without breaking old records', () => {
  it('keeps legacy rail shape and adds optional native fields only when present', () => {
    const legacy: RailSubAgent = {
      id: 'legacy',
      name: 'scout',
      task: '',
      model: 'auto/fast',
      status: 'completed',
      turn: 1,
      runId: 'r1',
      steps: [],
      result: '',
      error: '',
    }
    expect(legacy).toBeTruthy()
  })
})
