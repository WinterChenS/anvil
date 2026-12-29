import { cleanup, fireEvent, render, screen, within } from '@testing-library/react'
import { useState, type ReactNode } from 'react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { LanguageProvider } from '../../../i18n/LanguageProvider'
import type { LanguageEnvironment } from '../../../i18n/language'
import type { RailSubAgent, SessionEvent } from '../../../chat/client'
import { buildTurnParts, type LiveSubAgent, type TurnPart } from '../../../chat/useChatSession'
import {
  AgentActivityButton,
  SubAgentButton,
  SubAgentDrawer,
  SubAgentList,
  mergeSubAgents,
  subAgentFromLive,
} from '../SubAgents'
import { TurnPartsList, applyArchiveCompletedSubAgents } from '../ChatPage'

afterEach(() => cleanup())

const environment: LanguageEnvironment = {
  initialLanguage: () => 'zh-CN',
  storage: { load: async () => undefined, save: async () => undefined },
  apply: () => undefined,
}

function wrap(node: ReactNode) {
  return <LanguageProvider environment={environment}>{node}</LanguageProvider>
}

let seq = 0
function event(kind: SessionEvent['kind'], payload: Record<string, unknown>): SessionEvent {
  seq += 1
  return {
    sessionId: 'pi-1',
    runId: 'run-a',
    seq,
    kind,
    at: '2026-11-17T00:00:00Z',
    payload,
  }
}

function agentOf(events: SessionEvent[]): LiveSubAgent {
  const part = buildTurnParts(events, 'run-a').find((entry) => entry.kind === 'agent')
  if (!part || part.kind !== 'agent') throw new Error('no agent part')
  return part.agent
}

describe('sub-agent parts', () => {
  it('folds one child into a single card instead of one card per event', () => {
    const agent = agentOf([
      event('sub_agent', {
        agentId: 'child-1',
        name: 'scout',
        task: 'count the files',
        model: 'gpt-6-astra',
        status: 'running',
        phase: 'started',
      }),
      event('sub_agent', { agentId: 'child-1', status: 'running', phase: 'text', text: 'count' }),
      event('sub_agent', { agentId: 'child-1', status: 'running', phase: 'text', text: 'ing' }),
      event('sub_agent', {
        agentId: 'child-1',
        status: 'completed',
        phase: 'completed',
        result: '42 files',
      }),
    ])
    expect(agent.id).toBe('child-1')
    expect(agent.name).toBe('scout')
    expect(agent.task).toBe('count the files')
    expect(agent.model).toBe('gpt-6-astra')
    expect(agent.status).toBe('completed')
    expect(agent.steps).toHaveLength(1)
    expect(agent.steps[0]).toMatchObject({ kind: 'text', text: 'counting' })
    expect(agent.result).toBe('42 files')
  })

  /// PI-SUBAGENT-06 desktop defect: the async tool receipt and the launch
  /// event are one child. Folding the receipt into the started card removes
  /// the anonymous `runId` duplicate from the live panel.
  it('folds an async receipt into the launched child card instead of an anonymous row', () => {
    const receipt = (seqOffset = 0) =>
      event('sub_agent', {
        agentId: 'run-1',
        status: 'running',
        phase: 'status',
        mode: 'async',
        modeSource: 'tool_receipt_async_dir',
        operation: 'single',
        runId: 'run-1',
        toolCallId: 'call_1',
        asyncReceipt: true,
        ...(seqOffset > 0 ? { durationMs: seqOffset } : {}),
      })
    const parts = buildTurnParts(
      [
        event('sub_agent', {
          agentId: 'call_1#0',
          name: 'scout',
          task: 'fixture task',
          status: 'running',
          phase: 'started',
          mode: 'async',
          operation: 'single',
          toolCallId: 'call_1',
        }),
        receipt(),
        receipt(1),
      ],
      'run-a',
    )
    const agents = parts.filter((part) => part.kind === 'agent')
    expect(agents).toHaveLength(1)
    const agent = agents[0].kind === 'agent' ? agents[0].agent : null
    expect(agent?.id).toBe('call_1#0')
    expect(agent?.name).toBe('scout')
    expect(agent?.task).toBe('fixture task')
    expect(agent?.nativeRunId).toBe('run-1')
    expect(agent?.toolCallId).toBe('call_1')
    expect(agent?.asyncReceipt).toBe(true)
    expect(agent?.modeSource).toBe('tool_receipt_async_dir')
  })

  /// Parallel children stay separate: an ambiguous receipt sharing their tool
  /// call must not fold two named children together.
  it('keeps parallel children apart when an async receipt shares their tool call', () => {
    const parts = buildTurnParts(
      [
        event('sub_agent', {
          agentId: 'call_2#0',
          name: 'scout',
          task: 'count files',
          status: 'running',
          phase: 'started',
          mode: 'async',
          operation: 'parallel',
          toolCallId: 'call_2',
        }),
        event('sub_agent', {
          agentId: 'call_2#1',
          name: 'reviewer',
          task: 'read the diff',
          status: 'running',
          phase: 'started',
          mode: 'async',
          operation: 'parallel',
          toolCallId: 'call_2',
        }),
        event('sub_agent', {
          agentId: 'run-2',
          status: 'running',
          phase: 'status',
          mode: 'async',
          modeSource: 'tool_receipt_async_dir',
          operation: 'parallel',
          runId: 'run-2',
          toolCallId: 'call_2',
          asyncReceipt: true,
        }),
      ],
      'run-a',
    )
    const named = parts
      .filter((part): part is Extract<TurnPart, { kind: 'agent' }> => part.kind === 'agent')
      .filter((part) => part.agent.id.startsWith('call_2#'))
      .map((part) => [part.agent.id, part.agent.name])
    expect(named).toEqual([
      ['call_2#0', 'scout'],
      ['call_2#1', 'reviewer'],
    ])
  })

  it('keeps two children apart and in the order they were announced', () => {
    const parts = buildTurnParts(
      [
        event('sub_agent', { agentId: 'a', name: 'scout', status: 'running', phase: 'started' }),
        event('sub_agent', { agentId: 'b', name: 'reviewer', status: 'running', phase: 'started' }),
        event('sub_agent', { agentId: 'a', status: 'completed', phase: 'completed' }),
      ],
      'run-a',
    )
    const agents = parts.filter((part) => part.kind === 'agent')
    expect(agents).toHaveLength(2)
    expect(agents[0].kind === 'agent' && agents[0].agent.name).toBe('scout')
    expect(agents[1].kind === 'agent' && agents[1].agent.name).toBe('reviewer')
  })

  it('closes a tool row when its result arrives and keeps text around it', () => {
    const agent = agentOf([
      event('sub_agent', { agentId: 'a', name: 'scout', status: 'running', phase: 'started' }),
      event('sub_agent', { agentId: 'a', status: 'running', phase: 'text', text: 'checking' }),
      event('sub_agent', {
        agentId: 'a',
        status: 'running',
        phase: 'tool',
        tool: { name: 'command', args: { command: 'ls' } },
      }),
      event('sub_agent', {
        agentId: 'a',
        status: 'running',
        phase: 'tool_result',
        tool: { name: 'command', ok: true, output: '42 files' },
      }),
      event('sub_agent', { agentId: 'a', status: 'running', phase: 'text', text: 'done' }),
    ])
    expect(agent.steps.map((step) => step.kind)).toEqual(['text', 'tool', 'text'])
    const tool = agent.steps[1]
    expect(tool.kind === 'tool' && tool.ok).toBe(true)
    expect(tool.kind === 'tool' && tool.output).toBe('42 files')
  })

  /// pi's extension re-sends the whole transcript; appending would triple every
  /// line, so the row replaces the content.
  it('replaces the content when the runtime sends a snapshot', () => {
    const agent = agentOf([
      event('sub_agent', { agentId: 'a', name: 'scout', status: 'running', phase: 'started' }),
      event('sub_agent', { agentId: 'a', status: 'running', phase: 'text', text: 'first pass' }),
      event('sub_agent', {
        agentId: 'a',
        status: 'running',
        phase: 'snapshot',
        steps: [
          { kind: 'text', text: 'counting files' },
          { kind: 'tool', name: 'bash', args: { command: 'ls | wc -l' } },
          { kind: 'tool_result', name: 'bash', ok: true, output: '42' },
          { kind: 'text', text: '42 files' },
        ],
      }),
    ])
    expect(agent.steps.map((step) => step.kind)).toEqual(['text', 'tool', 'text'])
    expect(agent.steps[0]).toMatchObject({ kind: 'text', text: 'counting files' })
    expect(agent.steps[1]).toMatchObject({ kind: 'tool', name: 'bash', ok: true, output: '42' })
    expect(agent.steps[2]).toMatchObject({ kind: 'text', text: '42 files' })
  })

  /// codex sends the finished message after the deltas, so the final copy must
  /// replace the tail rather than printing the answer twice.
  it('uses the final copy instead of repeating the streamed answer', () => {
    const agent = agentOf([
      event('sub_agent', { agentId: 'a', name: 'scout', status: 'running', phase: 'started' }),
      event('sub_agent', { agentId: 'a', status: 'running', phase: 'text', text: '42 fi' }),
      event('sub_agent', {
        agentId: 'a',
        status: 'running',
        phase: 'text',
        text: '42 files under src',
        final: true,
      }),
    ])
    expect(agent.steps).toHaveLength(1)
    expect(agent.steps[0]).toMatchObject({ kind: 'text', text: '42 files under src' })
  })

  it('keeps a failed child that never produced anything visible', () => {
    const agent = agentOf([
      event('sub_agent', { agentId: 'a', name: 'worker', status: 'running', phase: 'started' }),
      event('sub_agent', {
        agentId: 'a',
        status: 'failed',
        phase: 'failed',
        error: 'model quota exhausted',
      }),
    ])
    expect(agent.status).toBe('failed')
    expect(agent.error).toBe('model quota exhausted')
    expect(agent.steps).toHaveLength(0)
  })
})


const base: LiveSubAgent = {
  id: 'child',
  name: 'scout',
  model: '',
  task: '',
  status: 'running',
  parentId: '',
  step: null,
  steps: [],
  result: '',
  error: '',
  usage: null,
}
describe('sub-agent surfaces', () => {
  const agent: LiveSubAgent = {
    id: 'child-1',
    name: 'scout',
    model: 'gpt-6-astra',
    task: 'count the rust files',
    status: 'running',
    parentId: 'main',
    step: null,
    steps: [
      { kind: 'text', text: 'counting files', channel: 'thinking' },
      { kind: 'tool', name: 'bash', args: '{"command":"ls"}', ok: true, output: '42' },
      { kind: 'text', text: 'there are 42 files', channel: 'answer' },
    ],
    result: '',
    error: '',
    usage: null,
  }

  it('says nothing in the transcript: a delegation is not the parent talking', () => {
    const { container } = render(
      wrap(
        <TurnPartsList
          parts={[
            { kind: 'text', key: 'a', text: 'before the hand-off' },
            { kind: 'agent', key: 'b', agent },
            { kind: 'text', key: 'c', text: 'after the hand-off' },
          ]}
        />,
      ),
    )
    expect(screen.getByText('before the hand-off')).toBeInTheDocument()
    expect(screen.getByText('after the hand-off')).toBeInTheDocument()
    // No row, no card, no child words — the panel is the only place they live.
    expect(container.textContent).not.toContain('counting files')
    expect(container.textContent).not.toContain('there are 42 files')
    expect(container.querySelector('[data-testid="chat-subagent-row"]')).toBeNull()
  })

  it('shows the brief as markdown, not as raw text', () => {
    render(
      wrap(
        <SubAgentDrawer
          agent={subAgentFromLive({ ...agent, task: 'Fix **bugs** in `mailer.py`' })}
          onClose={() => undefined}
          onArchive={() => undefined}
        />,
      ),
    )
    const brief = screen.getByTestId('chat-subagent-brief')
    expect(within(brief).getByText('bugs').tagName).toBe('STRONG')
    expect(within(brief).getByText('mailer.py').tagName).toBe('CODE')
  })

  it('folds the child reasoning away and keeps the answer as prose', () => {
    render(
      wrap(<SubAgentDrawer agent={subAgentFromLive(agent)} onClose={() => undefined} onArchive={() => undefined} />),
    )
    const panel = screen.getByTestId('chat-subagent-drawer')
    // Reasoning is a disclosure, closed by default; the answer is not.
    const think = panel.querySelector('details.chat-subagent-think')
    expect(think).not.toBeNull()
    expect(think?.textContent).toContain('counting files')
    expect(within(panel).getByText('there are 42 files')).toBeInTheDocument()
  })

  it('shows what a tool ran and what it printed', () => {
    render(
      wrap(<SubAgentDrawer agent={subAgentFromLive(agent)} onClose={() => undefined} onArchive={() => undefined} />),
    )
    const panel = screen.getByTestId('chat-subagent-drawer')
    expect(within(panel).getByText('bash')).toBeInTheDocument()
    // The command is shown as a command, not as `{"command":"ls"}`.
    expect(within(panel).getByText('ls')).toBeInTheDocument()
    expect(within(panel).getByText('42')).toBeInTheDocument()
  })

  it('says the child has not started rather than showing an empty panel', () => {
    render(
      wrap(
        <SubAgentDrawer
          agent={subAgentFromLive({ ...agent, steps: [] })}
          onClose={() => undefined}
          onArchive={() => undefined}
        />,
      ),
    )
    expect(screen.getByTestId('chat-subagent-waiting').textContent).toContain('等待它开始工作')
  })

  it('shows the failure reason instead of pretending it finished', () => {
    render(
      wrap(
        <SubAgentDrawer
          agent={subAgentFromLive({ ...agent, steps: [], status: 'failed', error: 'model quota exhausted' })}
          onClose={() => undefined}
          onArchive={() => undefined}
        />,
      ),
    )
    const panel = screen.getByTestId('chat-subagent-drawer')
    expect(within(panel).getByText(/失败/)).toBeInTheDocument()
    expect(within(panel).getByText('model quota exhausted')).toBeInTheDocument()
  })

  it('falls back to the final answer when no transcript arrived', () => {
    render(
      wrap(
        <SubAgentDrawer
          agent={subAgentFromLive({ ...agent, steps: [], status: 'completed', result: '42 files under src' })}
          onClose={() => undefined}
          onArchive={() => undefined}
        />,
      ),
    )
    expect(screen.getByText(/已完成/)).toBeInTheDocument()
    expect(screen.getByText('42 files under src')).toBeInTheDocument()
  })
})

describe('unified agent activity', () => {
  const worker = (overrides: Record<string, unknown> = {}) => ({
    id: 'w-1',
    sessionId: 'pi-1',
    agent: 'worker',
    task: 'implement the tabbed browser',
    model: 'provider/model',
    status: 'running',
    startedAt: '2026-12-23T01:00:00Z',
    elapsedMs: 65_000,
    ...overrides,
  })

  it('shows one trigger for both kinds and combines running counts', () => {
    const agents = [
      subAgentFromLive({ ...base, id: 'a', status: 'running', name: 'scout', task: 'count files' }),
      subAgentFromLive({ ...base, id: 'b', status: 'completed', name: 'reviewer' }),
      subAgentFromLive({ ...base, id: 'c', status: 'failed', name: 'broken' }),
    ]
    const workers = [
      worker(),
      worker({ id: 'w-done', status: 'completed' }),
    ]
    render(
      wrap(
        <SubAgentButton
          agents={agents}
          workers={workers}
          open={false}
          onToggle={() => undefined}
        />,
      ),
    )
    expect(screen.getAllByTestId('chat-subagent-trigger')).toHaveLength(1)
    expect(screen.queryByTestId('chat-worker-trigger')).toBeNull()
    const trigger = screen.getByTestId('chat-subagent-trigger')
    // One running sub-agent + one running worker; failed only counts sub-agents.
    expect(trigger).toHaveAttribute('data-running', '2')
    expect(trigger).toHaveAttribute('data-failed', '1')
    expect(trigger).toHaveAttribute('title', '子 Bot / 后台任务')
    expect(trigger).toHaveAttribute('aria-label', '子 Bot / 后台任务')
    expect(trigger).toHaveTextContent('2 运行中')
    // Three agents + the running worker.
    expect(trigger).toHaveTextContent('共 4')
    expect(screen.getByTestId('chat-subagent-running-icon')).toHaveClass('is-loading')
  })

  it('lists both kinds in one panel as task, model and status, without badge or evidence noise', () => {
    const onOpen = vi.fn()
    const agents = [
      subAgentFromLive({ ...base, id: 'a', status: 'running', name: 'scout', task: 'count files' }),
    ]
    const workers = [worker(), worker({ id: 'w-done', status: 'completed' })]
    render(
      wrap(
        <AgentActivityButton
          agents={agents}
          workers={workers}
          open
          onToggle={() => undefined}
          activeId={null}
          onOpen={onOpen}
          onArchive={() => undefined}
          onArchiveCompleted={() => undefined}
          onClose={() => undefined}
        />,
      ),
    )
    const popover = screen.getByTestId('chat-subagent-popover')
    expect(popover).toHaveAttribute('aria-label', '子 Bot / 后台任务')
    expect(popover).toHaveTextContent('子 Bot / 后台任务')
    const subRow = screen.getByTestId('chat-subagent-item').closest('li') as HTMLElement
    expect(within(subRow).getByTitle('count files')).toHaveTextContent('count files')
    // No reported evidence yet: the row says so instead of printing layers.
    expect(within(subRow).getByTestId('chat-subagent-row-model')).toHaveTextContent('尚未确认')
    expect(within(subRow).getByTestId('chat-subagent-row-status')).toHaveTextContent('运行中')
    expect(within(subRow).queryByTestId('chat-activity-kind')).toBeNull()
    expect(within(subRow).queryByTestId('chat-subagent-row-mode')).toBeNull()
    expect(subRow).not.toHaveTextContent('子 Bot')
    expect(subRow).not.toHaveTextContent('未指定模式')
    expect(subRow).not.toHaveTextContent('请求模型')
    expect(subRow).not.toHaveTextContent('实际模型（上游回报）')
    expect(subRow).not.toHaveTextContent('运行时事件')
    fireEvent.click(screen.getByTestId('chat-subagent-item'))
    expect(onOpen).toHaveBeenCalledWith('a')

    const workerRow = screen.getByTestId('chat-worker-item')
    expect(workerRow).toHaveTextContent('implement the tabbed browser')
    expect(within(workerRow).getByTestId('chat-worker-row-model')).toHaveTextContent(
      'provider/model',
    )
    expect(within(workerRow).getByTestId('chat-worker-row-status')).toHaveTextContent('运行中')
    expect(within(workerRow).queryByTestId('chat-activity-kind')).toBeNull()
    expect(within(workerRow).queryByTestId('chat-activity-mode')).toBeNull()
    expect(workerRow).not.toHaveTextContent('后台任务')
    expect(workerRow).not.toHaveTextContent('异步')
    expect(workerRow).not.toHaveTextContent('已运行')
    // Finished workers are not listed as active background tasks.
    expect(screen.getAllByTestId('chat-worker-item')).toHaveLength(1)
  })

  it('leaves the model off a worker row that has no concrete model id', () => {
    render(
      wrap(
        <SubAgentList
          agents={[]}
          workers={[worker({ id: 'w-plain', model: null, task: 'check the build output' })]}
          activeId={null}
          onOpen={() => undefined}
          onArchive={() => undefined}
          onArchiveCompleted={() => undefined}
          onClose={() => undefined}
        />,
      ),
    )
    const workerRow = screen.getByTestId('chat-worker-item')
    expect(workerRow).toHaveTextContent('check the build output')
    expect(within(workerRow).getByTestId('chat-worker-row-status')).toHaveTextContent('运行中')
    expect(within(workerRow).queryByTestId('chat-worker-row-model')).toBeNull()
  })

  it('works with only workers or only sub-agents, and renders nothing with neither', () => {
    const workerOnly = [worker()]
    const first = render(
      wrap(
        <AgentActivityButton agents={[]} workers={workerOnly} open onToggle={() => undefined} />,
      ),
    )
    const trigger = screen.getByTestId('chat-subagent-trigger')
    expect(trigger).toHaveAttribute('data-running', '1')
    expect(trigger).toHaveTextContent('1 运行中')
    expect(screen.getByTestId('chat-subagent-running-icon')).toBeInTheDocument()
    expect(screen.getByTestId('chat-worker-item')).toBeInTheDocument()
    fireEvent.click(screen.getByLabelText('关闭子 Bot / 后台任务面板'))
    first.unmount()

    const onlyAgent = render(
      wrap(
        <AgentActivityButton
          agents={[subAgentFromLive({ ...base, id: 'solo', status: 'completed' })]}
          workers={[]}
          open={false}
          onToggle={() => undefined}
        />,
      ),
    )
    expect(screen.getByTestId('chat-subagent-trigger')).toHaveTextContent('子 Bot')
    onlyAgent.unmount()

    const empty = render(
      wrap(<AgentActivityButton agents={[]} workers={[]} open={false} onToggle={() => undefined} />),
    )
    expect(empty.container).toBeEmptyDOMElement()
  })

  it('closes on an outside press but ignores presses inside the panel or on the trigger', () => {
    const agents = [
      subAgentFromLive({ ...base, id: 'a', status: 'running', name: 'scout', task: 'count files' }),
    ]
    const workers = [worker()]
    function Harness() {
      const [open, setOpen] = useState(false)
      return (
        <AgentActivityButton
          agents={agents}
          workers={workers}
          open={open}
          onToggle={() => setOpen((value) => !value)}
          onClose={() => setOpen(false)}
        />
      )
    }
    render(wrap(<Harness />))
    const trigger = screen.getByTestId('chat-subagent-trigger')
    // Opening via the trigger: pointerdown on it must not close before its
    // click toggles the panel open.
    fireEvent.pointerDown(trigger)
    fireEvent.mouseDown(trigger)
    fireEvent.click(trigger)
    expect(screen.getByTestId('chat-subagent-popover')).toBeInTheDocument()

    // Pressing inside the panel (a worker row) leaves it open.
    const workerRow = screen.getByTestId('chat-worker-item')
    fireEvent.pointerDown(workerRow)
    fireEvent.mouseDown(workerRow)
    fireEvent.click(workerRow)
    expect(screen.getByTestId('chat-subagent-popover')).toBeInTheDocument()

    // A pointer press outside closes it.
    fireEvent.pointerDown(document.body)
    expect(screen.queryByTestId('chat-subagent-popover')).toBeNull()

    // Reopen; a mousedown outside closes it too (environments without pointer events).
    fireEvent.pointerDown(trigger)
    fireEvent.mouseDown(trigger)
    fireEvent.click(trigger)
    expect(screen.getByTestId('chat-subagent-popover')).toBeInTheDocument()
    fireEvent.mouseDown(document.body)
    expect(screen.queryByTestId('chat-subagent-popover')).toBeNull()

    // While open, pressing the trigger toggles it closed exactly once.
    fireEvent.pointerDown(trigger)
    fireEvent.mouseDown(trigger)
    fireEvent.click(trigger)
    expect(screen.getByTestId('chat-subagent-popover')).toBeInTheDocument()
    fireEvent.pointerDown(trigger)
    fireEvent.mouseDown(trigger)
    fireEvent.click(trigger)
    expect(screen.queryByTestId('chat-subagent-popover')).toBeNull()
  })

  it('archives only finished sub-agents, never running ones or workers', () => {
    const onArchiveCompleted = vi.fn()
    const agents = [
      subAgentFromLive({ ...base, id: 'running', status: 'running' }),
      subAgentFromLive({ ...base, id: 'done', status: 'completed' }),
      subAgentFromLive({ ...base, id: 'failed', status: 'failed' }),
    ]
    render(
      wrap(
        <SubAgentList
          agents={agents}
          workers={[worker()]}
          activeId={null}
          onOpen={() => undefined}
          onArchive={() => undefined}
          onArchiveCompleted={onArchiveCompleted}
          onClose={() => undefined}
        />,
      ),
    )
    const button = screen.getByTestId('chat-subagent-archive-completed')
    fireEvent.click(button)
    expect(onArchiveCompleted).toHaveBeenCalledWith(['done', 'failed'])
    expect(screen.getByTestId('chat-worker-item')).toBeInTheDocument()
  })
})

describe('sub-agent counts and merging', () => {
  const rail = (id: string, status: string, turn = 1): RailSubAgent => ({
    id,
    name: id,
    task: '',
    model: '',
    status,
    turn,
    runId: `r${turn}`,
    steps: [],
    result: '',
    error: '',
  })

  it('counts running and failed agents on the composer control', () => {
    const agents = [
      subAgentFromLive({ ...base, id: 'a', status: 'running' }),
      subAgentFromLive({ ...base, id: 'b', status: 'waiting' }),
      subAgentFromLive({ ...base, id: 'c', status: 'failed' }),
      subAgentFromLive({ ...base, id: 'd', status: 'completed' }),
    ]
    render(wrap(<SubAgentButton agents={agents} open={false} onToggle={() => undefined} />))
    const trigger = screen.getByTestId('chat-subagent-trigger')
    expect(trigger.getAttribute('data-running')).toBe('2')
    expect(trigger.getAttribute('data-failed')).toBe('1')
    expect(within(trigger).getByText('2 运行中')).toBeInTheDocument()
    expect(within(screen.getByTestId('chat-subagent-failed')).getByText('1 失败')).toBeInTheDocument()
  })

  it('uses a spinning loader icon while any sub-agent is running and layers otherwise', () => {
    const running = [
      subAgentFromLive({ ...base, id: 'a', status: 'running' }),
      subAgentFromLive({ ...base, id: 'b', status: 'completed' }),
    ]
    const { rerender } = render(
      wrap(<SubAgentButton agents={running} open={false} onToggle={() => undefined} />),
    )
    const trigger = screen.getByTestId('chat-subagent-trigger')
    const icon = screen.getByTestId('chat-subagent-running-icon')
    expect(icon).toHaveClass('is-loading')
    expect(icon.querySelector('svg')).not.toBeNull()
    expect(trigger).toHaveAttribute('title', '子 Bot / 后台任务')

    rerender(
      wrap(
        <SubAgentButton
          agents={[subAgentFromLive({ ...base, id: 'b', status: 'completed' })]}
          open={false}
          onToggle={() => undefined}
        />,
      ),
    )
    expect(screen.queryByTestId('chat-subagent-running-icon')).toBeNull()
    expect(screen.getByTestId('chat-subagent-trigger').querySelector('svg')).not.toBeNull()
  })

  it('offers archive-completed only when finished agents are visible', () => {
    const onlyRunning = [
      subAgentFromLive({ ...base, id: 'r', status: 'running' }),
      subAgentFromLive({ ...base, id: 'p', status: 'pending' }),
      subAgentFromLive({ ...base, id: 'w', status: 'waiting' }),
    ]
    const { rerender } = render(
      wrap(
        <SubAgentList
          agents={onlyRunning}
          activeId={null}
          onOpen={() => undefined}
          onArchive={() => undefined}
          onArchiveCompleted={() => undefined}
          onClose={() => undefined}
        />,
      ),
    )
    expect(screen.queryByTestId('chat-subagent-archive-completed')).toBeNull()

    const onArchiveCompleted = vi.fn()
    rerender(
      wrap(
        <SubAgentList
          agents={[
            ...onlyRunning,
            subAgentFromLive({ ...base, id: 'done', status: 'completed' }),
            subAgentFromLive({ ...base, id: 'failed', status: 'failed' }),
            subAgentFromLive({ ...base, id: 'stopped', status: 'interrupted' }),
          ]}
          activeId={null}
          onOpen={() => undefined}
          onArchive={() => undefined}
          onArchiveCompleted={onArchiveCompleted}
          onClose={() => undefined}
        />,
      ),
    )
    const button = screen.getByTestId('chat-subagent-archive-completed')
    expect(button).toHaveTextContent('归档已完成')
    fireEvent.click(button)
    expect(onArchiveCompleted).toHaveBeenCalledWith(['done', 'failed', 'stopped'])
  })

  it('persists bulk archives, closes an archived drawer and notifies with the count', () => {
    window.localStorage.clear()
    window.localStorage.setItem(
      'anvil.chat.subagents.archived.conv-1',
      JSON.stringify(['older']),
    )
    const notify = vi.fn()
    const result = applyArchiveCompletedSubAgents({
      archived: ['older'],
      ids: ['done', 'failed'],
      activeId: 'done',
      conversationId: 'conv-1',
      notify,
      message: '已归档 2 个已完成的子 Bot。',
    })
    expect(result.archived).toEqual(['older', 'done', 'failed'])
    expect(result.activeId).toBeNull()
    expect(
      JSON.parse(window.localStorage.getItem('anvil.chat.subagents.archived.conv-1') ?? 'null'),
    ).toEqual(['older', 'done', 'failed'])
    expect(notify).toHaveBeenCalledWith('已归档 2 个已完成的子 Bot。')

    const keepActive = applyArchiveCompletedSubAgents({
      archived: result.archived,
      ids: ['failed'],
      activeId: 'live',
      conversationId: 'conv-1',
      notify,
      message: '已归档 1 个已完成的子 Bot。',
    })
    expect(keepActive.activeId).toBe('live')
    expect(keepActive.archived).toEqual(['older', 'done', 'failed'])
  })

  it('merges the stored list with the live one by agent id and puts live work first', () => {
    const merged = mergeSubAgents(
      [rail('done', 'completed', 1), rail('live', 'running', 2)],
      [{ ...base, id: 'live', status: 'completed' }],
    )
    expect(merged.map((agent) => agent.id)).toEqual(['done', 'live'])
    // The live copy is fresher, and the stored turn survives the merge.
    expect(merged[1].status).toBe('completed')
    expect(merged[1].turn).toBe(2)
  })

  it('keeps an agent the rail has not seen yet', () => {
    const merged = mergeSubAgents([], [{ ...base, id: 'fresh', status: 'running' }])
    expect(merged).toHaveLength(1)
    expect(merged[0].turn).toBe(0)
  })
})
