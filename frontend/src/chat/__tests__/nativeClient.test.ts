import { afterEach, describe, expect, it, vi } from 'vitest'
import { nativeSubagentControl, nativeSubagentStatus } from '../client'

interface TauriWindow extends Window {
  __TAURI_INTERNALS__?: {
    invoke: (command: string, args?: Record<string, unknown>) => Promise<unknown>
  }
}

afterEach(() => {
  delete (window as TauriWindow).__TAURI_INTERNALS__
})

describe('native sub-agent host commands', () => {
  it('calls only the typed status/control commands with bounded session/run args', async () => {
    const invoke = vi.fn(async (command: string) => {
      if (command === 'native_subagents_status') return []
      if (command === 'native_subagents_control') {
        return {
          action: 'stop',
          runId: 'run-1',
          phase: 'applied',
          state: 'cancelled',
          started: true,
          detail: 'stopped',
        }
      }
      throw new Error(`unexpected command ${command}`)
    })
    ;(window as TauriWindow).__TAURI_INTERNALS__ = { invoke }

    await nativeSubagentStatus('s1')
    expect(invoke).toHaveBeenLastCalledWith('native_subagents_status', { sessionId: 's1' })

    await nativeSubagentStatus('s1', { runId: 'run-1', reattach: true })
    expect(invoke).toHaveBeenLastCalledWith('native_subagents_status', {
      sessionId: 's1',
      runId: 'run-1',
      reattach: true,
    })

    const receipt = await nativeSubagentControl({
      sessionId: 's1',
      runId: 'run-1',
      action: 'stop',
      approvalId: 'ui-abc',
      confirm: true,
    })
    expect(invoke).toHaveBeenLastCalledWith('native_subagents_control', {
      sessionId: 's1',
      runId: 'run-1',
      action: 'stop',
      approvalId: 'ui-abc',
      confirm: true,
    })
    expect(receipt).toMatchObject({ action: 'stop', phase: 'applied', started: true })
  })

  it('surfaces a missing desktop host instead of silently pretending success', async () => {
    await expect(nativeSubagentStatus('s1')).rejects.toMatchObject({ name: 'SessionUnavailable' })
    await expect(
      nativeSubagentControl({
        sessionId: 's1',
        runId: 'run-1',
        action: 'resume',
        approvalId: 'ui-abc',
        confirm: true,
      }),
    ).rejects.toMatchObject({ name: 'SessionUnavailable' })
  })

  it('passes optional steer/resume/targeted-stop inputs through the same typed command', async () => {
    const invoke = vi.fn(async () => ({
      action: 'steer',
      runId: 'run-1',
      phase: 'applied',
      state: 'running',
      started: false,
      detail: 'applied',
    }))
    ;(window as TauriWindow).__TAURI_INTERNALS__ = { invoke }
    await nativeSubagentControl({
      sessionId: 's1',
      runId: 'run-1',
      action: 'steer',
      approvalId: 'ui-steer',
      confirm: true,
      mode: 'follow_up',
      message: 'nudge',
    })
    expect(invoke).toHaveBeenLastCalledWith('native_subagents_control', {
      sessionId: 's1',
      runId: 'run-1',
      action: 'steer',
      approvalId: 'ui-steer',
      confirm: true,
      mode: 'follow_up',
      message: 'nudge',
    })
    await nativeSubagentControl({
      sessionId: 's1',
      runId: 'run-1',
      action: 'stop',
      approvalId: 'ui-target',
      confirm: true,
      targetIndex: 0,
    })
    expect(invoke).toHaveBeenLastCalledWith('native_subagents_control', {
      sessionId: 's1',
      runId: 'run-1',
      action: 'stop',
      approvalId: 'ui-target',
      confirm: true,
      targetIndex: 0,
    })
  })
})
