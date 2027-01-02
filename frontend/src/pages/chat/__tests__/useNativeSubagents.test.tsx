import { act, cleanup, render } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import type { NativeControlReceipt, NativeRunView } from '../../../chat/client'
import {
  NATIVE_STATUS_PENDING_TIMEOUT_MS,
  NATIVE_STATUS_POLL_MS,
  isNativeRunTerminal,
  useNativeSubagents,
  type NativeSubagentsClient,
} from '../useNativeSubagents'

afterEach(() => {
  cleanup()
  vi.useRealTimers()
})

function run(overrides: Partial<NativeRunView> = {}): NativeRunView {
  return {
    runId: 'run-1',
    mode: 'async',
    operation: 'single',
    agents: ['scout'],
    requested: {},
    state: 'running',
    requiresUserAction: false,
    createdAtMs: 1,
    hostDeadlineAtMs: 1000,
    deadlineSource: 'host-default',
    hasParent: true,
    hasRunner: true,
    statusSource: 'host_binding',
    supportedControls: ['interrupt', 'stop'],
    steerSupported: false,
    ...overrides,
  }
}

function receipt(overrides: Partial<NativeControlReceipt> = {}): NativeControlReceipt {
  return {
    action: 'stop',
    runId: 'run-1',
    phase: 'applied',
    state: 'cancelled',
    started: true,
    detail: 'stopped by trusted UI user action; no retry',
    ...overrides,
  }
}

type Probe = ReturnType<typeof useNativeSubagents> | null

function Harness({
  client,
  sessionId,
  active,
  sample = false,
  probe,
}: {
  client: NativeSubagentsClient
  sessionId: string | null
  active: boolean
  sample?: boolean
  probe: { current: Probe }
}) {
  probe.current = useNativeSubagents({ client, sessionId, sample, active })
  return null
}

describe('useNativeSubagents', () => {
  it('polls only while active, throttles duplicate reads and never scans on a closed panel', async () => {
    vi.useFakeTimers()
    const status = vi.fn(async () => [run({ state: 'completed' })])
    const control = vi.fn(async () => receipt())
    const client: NativeSubagentsClient = { status, control }
    const probe: { current: Probe } = { current: null }
    const { rerender } = render(
      <Harness client={client} sessionId="s1" active={false} probe={probe} />,
    )
    await act(async () => {})
    expect(status).not.toHaveBeenCalled()

    rerender(<Harness client={client} sessionId="s1" active probe={probe} />)
    await act(async () => {})
    expect(status).toHaveBeenCalledTimes(1)
    expect(status).toHaveBeenLastCalledWith({ sessionId: 's1' })
    expect(probe.current?.runs).toHaveLength(1)

    // A rapid manual refresh is throttled; it must not duplicate the request.
    await act(async () => {
      await probe.current?.refresh()
    })
    expect(status).toHaveBeenCalledTimes(1)

    // Before the poll interval no request is made.
    await act(async () => {
      vi.advanceTimersByTime(NATIVE_STATUS_POLL_MS - 500)
      await Promise.resolve()
    })
    expect(status).toHaveBeenCalledTimes(1)

    await act(async () => {
      vi.advanceTimersByTime(600)
      await Promise.resolve()
    })
    expect(status).toHaveBeenCalledTimes(2)

    rerender(<Harness client={client} sessionId="s1" active={false} probe={probe} />)
    await act(async () => {
      vi.advanceTimersByTime(NATIVE_STATUS_POLL_MS * 3)
      await Promise.resolve()
    })
    expect(status).toHaveBeenCalledTimes(2)
  })

  it('never polls a sample or sessionless conversation even when marked active', async () => {
    vi.useFakeTimers()
    const status = vi.fn(async () => [run()])
    const client: NativeSubagentsClient = { status, control: async () => receipt() }
    const probe: { current: Probe } = { current: null }
    const { rerender } = render(
      <Harness client={client} sessionId={null} active probe={probe} />,
    )
    await act(async () => {})
    rerender(<Harness client={client} sessionId="s1" sample active probe={probe} />)
    await act(async () => {})
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NATIVE_STATUS_POLL_MS * 2)
    })
    expect(status).not.toHaveBeenCalled()
  })

  it('keeps polling local non-terminal runs after activity ends until a terminal state', async () => {
    vi.useFakeTimers()
    expect(isNativeRunTerminal('unknown')).toBe(false)
    expect(isNativeRunTerminal('pending')).toBe(false)
    expect(isNativeRunTerminal('completed')).toBe(true)
    const rows = [
      [run({ state: 'pending' })],
      [run({ state: 'unknown' })],
      [run({ state: 'completed' })],
    ]
    let index = 0
    const status = vi.fn(async () => rows[Math.min(index++, rows.length - 1)])
    const client: NativeSubagentsClient = { status, control: async () => receipt() }
    const probe: { current: Probe } = { current: null }
    const { rerender } = render(
      <Harness client={client} sessionId="s1" active probe={probe} />,
    )
    await act(async () => {})
    expect(status).toHaveBeenCalledTimes(1)
    expect(probe.current?.runs[0]?.state).toBe('pending')

    rerender(<Harness client={client} sessionId="s1" active={false} probe={probe} />)
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NATIVE_STATUS_POLL_MS)
    })
    expect(status).toHaveBeenCalledTimes(2)
    expect(probe.current?.runs[0]?.state).toBe('unknown')

    await act(async () => {
      await vi.advanceTimersByTimeAsync(NATIVE_STATUS_POLL_MS)
    })
    expect(status).toHaveBeenCalledTimes(3)
    expect(probe.current?.runs[0]?.state).toBe('completed')

    await act(async () => {
      await vi.advanceTimersByTimeAsync(NATIVE_STATUS_POLL_MS * 2)
    })
    expect(status).toHaveBeenCalledTimes(3)
  })

  it('stops polling stale non-terminal runs after the bounded timeout', async () => {
    vi.useFakeTimers()
    const status = vi.fn(async () => [run({ state: 'unknown' })])
    const client: NativeSubagentsClient = { status, control: async () => receipt() }
    const probe: { current: Probe } = { current: null }
    const { rerender } = render(
      <Harness client={client} sessionId="s1" active probe={probe} />,
    )
    await act(async () => {})
    rerender(<Harness client={client} sessionId="s1" active={false} probe={probe} />)
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NATIVE_STATUS_PENDING_TIMEOUT_MS + NATIVE_STATUS_POLL_MS)
    })
    const callsAtTimeout = status.mock.calls.length
    expect(callsAtTimeout).toBeGreaterThan(1)
    await act(async () => {
      await vi.advanceTimersByTimeAsync(NATIVE_STATUS_POLL_MS * 3)
    })
    expect(status.mock.calls.length).toBe(callsAtTimeout)
  })

  it('runs reattach/control through the host client with one-shot approval ids and explicit phases', async () => {
    vi.useFakeTimers()
    const status = vi.fn(async () => [run()])
    let resolveControl: ((value: NativeControlReceipt) => void) | null = null
    const control = vi.fn(
      (input: { action: string }) =>
        new Promise<NativeControlReceipt>((resolve) => {
          if (input.action === 'resume') resolve(receipt({ action: 'resume', phase: 'planned', started: false }))
          else resolveControl = resolve
        }),
    )
    const client: NativeSubagentsClient = { status, control }
    const probe: { current: Probe } = { current: null }
    render(<Harness client={client} sessionId="s1" active probe={probe} />)
    await act(async () => {})
    status.mockClear()

    await act(async () => {
      await probe.current?.reattach('run-1')
    })
    expect(status).toHaveBeenCalledWith({ sessionId: 's1', runId: 'run-1', reattach: true })

    let pending: Promise<NativeControlReceipt | null> | null = null
    await act(async () => {
      pending = probe.current!.control('run-1', 'stop')
      await Promise.resolve()
    })
    expect(probe.current?.busy).toBe('run-1:stop')
    expect(control).toHaveBeenCalledTimes(1)
    const firstCall = control.mock.calls[0]![0] as Record<string, unknown>
    expect(firstCall).toMatchObject({
      sessionId: 's1',
      runId: 'run-1',
      action: 'stop',
      confirm: true,
    })
    expect(String(firstCall.approvalId)).not.toBe('')
    await act(async () => {
      resolveControl?.(receipt())
      await pending
    })
    expect(probe.current?.busy).toBeNull()
    expect(probe.current?.receipt).toMatchObject({ action: 'stop', phase: 'applied', started: true })

    await act(async () => {
      await probe.current?.control('run-1', 'resume')
    })
    const secondCall = control.mock.calls[1]![0] as Record<string, unknown>
    expect(secondCall.approvalId).not.toBe(firstCall.approvalId)
    expect(probe.current?.receipt).toMatchObject({ action: 'resume', phase: 'planned', started: false })

    control.mockRejectedValueOnce('{"code":"rejected","message":"run belongs to another session"}')
    await act(async () => {
      await probe.current?.control('run-1', 'stop')
    })
    expect(probe.current?.busy).toBeNull()
    expect(probe.current?.error).toBe('rejected: run belongs to another session')
  })

  it('forwards explicit steer mode/message and resume message inputs to the host client', async () => {
    vi.useFakeTimers()
    const status = vi.fn(async () => [run({ steerSupported: true, steerModes: ['steer', 'follow_up', 'auto'] })])
    const control = vi.fn(async (input: { action: string }) =>
      receipt({ action: input.action, phase: 'applied', started: input.action === 'resume' }),
    )
    const client: NativeSubagentsClient = { status, control }
    const probe: { current: Probe } = { current: null }
    render(<Harness client={client} sessionId="s1" active probe={probe} />)
    await act(async () => {})
    await act(async () => {
      await probe.current?.control('run-1', 'steer', { mode: 'follow_up', message: 'nudge' })
    })
    expect(control.mock.calls[0]![0]).toMatchObject({
      runId: 'run-1',
      action: 'steer',
      mode: 'follow_up',
      message: 'nudge',
      confirm: true,
    })
    await act(async () => {
      await probe.current?.control('run-1', 'resume', { message: 'continue' })
    })
    expect(control.mock.calls[1]![0]).toMatchObject({
      action: 'resume',
      message: 'continue',
      confirm: true,
    })
    const first = control.mock.calls[0]![0] as Record<string, unknown>
    const second = control.mock.calls[1]![0] as Record<string, unknown>
    expect(first.approvalId).not.toBe(second.approvalId)
  })

  it('drops stale session responses and resets state when the conversation changes', async () => {
    vi.useFakeTimers()
    let resolveFirst: ((rows: NativeRunView[]) => void) | null = null
    const status = vi.fn(
      (input: { sessionId: string }) =>
        new Promise<NativeRunView[]>((resolve) => {
          if (input.sessionId === 's1') resolveFirst = resolve
          else resolve([])
        }),
    )
    const client: NativeSubagentsClient = {
      status,
      control: async () => receipt(),
    }
    const probe: { current: Probe } = { current: null }
    const { rerender } = render(
      <Harness client={client} sessionId="s1" active probe={probe} />,
    )
    await act(async () => {})
    rerender(<Harness client={client} sessionId="s2" active probe={probe} />)
    await act(async () => {})
    await act(async () => {
      resolveFirst?.([run({ runId: 'stale-run' })])
      await Promise.resolve()
    })
    expect(probe.current?.runs).toEqual([])
    expect(probe.current?.receipt).toBeNull()
  })
})
