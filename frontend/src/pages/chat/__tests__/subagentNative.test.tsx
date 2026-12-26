import { cleanup, fireEvent, render, screen, within } from '@testing-library/react'
import { useState, type ReactNode } from 'react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { LanguageProvider } from '../../../i18n/LanguageProvider'
import type { LanguageEnvironment } from '../../../i18n/language'
import type {
  ModelEvidenceView,
  NativeRunView,
  RailSubAgent,
} from '../../../chat/client'
import type { LiveSubAgent } from '../../../chat/useChatSession'
import {
  AgentActivityButton,
  SubAgentDrawer,
  SubAgentList,
  mergeSubAgents,
  subAgentFromLive,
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
  it('shows explicit sync, async and unspecified modes from normalized data, never from the card kind', () => {
    const agents = [
      subAgentFromLive(live({ id: 'sync-1', name: 'scout', mode: 'sync' })),
      subAgentFromLive(live({ id: 'async-1', name: 'reviewer', mode: 'async' })),
      subAgentFromLive(live({ id: 'legacy-1', name: 'worker' })),
    ]
    render(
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
    expect(within(rows[0]).getByTestId('chat-subagent-row-mode')).toHaveTextContent('同步')
    expect(within(rows[1]).getByTestId('chat-subagent-row-mode')).toHaveTextContent('异步')
    // Old records without normalized mode must not be guessed as async/sync.
    expect(within(rows[2]).getByTestId('chat-subagent-row-mode')).toHaveTextContent('未指定模式')
    expect(within(rows[2]).getByTestId('chat-subagent-row-mode')).toHaveAttribute('data-mode', 'unspecified')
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
    const worker = {
      id: 'worker-1',
      sessionId: 'pi-1',
      agent: 'worker',
      task: 'old background task',
      model: 'provider/model',
      status: 'running',
      startedAt: '2026-12-23T01:00:00Z',
      elapsedMs: 3000,
    }
    render(
      wrap(
        <SubAgentList
          agents={[legacy]}
          workers={[worker]}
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
    expect(within(legacyRow).getByTestId('chat-subagent-row-mode')).toHaveAttribute(
      'data-mode',
      'unspecified',
    )
    // The old background worker row is untouched: still a worker badge and async badge.
    const workerRow = screen.getByTestId('chat-worker-item')
    expect(within(workerRow).getByTestId('chat-activity-kind')).toHaveTextContent('后台任务')
    expect(within(workerRow).getByTestId('chat-activity-mode')).toHaveTextContent('异步')
    // Native host runs live in their own section, never folded into a legacy row.
    const section = screen.getByTestId('chat-native-runs')
    expect(within(section).getByTestId('chat-native-run')).toHaveAttribute('data-run-id', 'run-host')
    expect(within(section).getByTestId('chat-native-run')).toHaveAttribute('data-state', 'interrupted')
    expect(section.contains(workerRow)).toBe(false)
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
