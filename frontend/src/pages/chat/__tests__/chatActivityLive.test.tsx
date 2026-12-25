// The live turn, drawn in two layers.
//
// A running turn used to spend one card per tool call. It now draws one compact
// row per segment: a group of adjacent calls, a lone call that opens straight
// into its output, and a folded row for reasoning. These tests pin the part a
// reader actually depends on — the calls are all still there, in their order,
// each with its own state and its own output — and that opening a row is a
// drawing operation only: no host call, no copy of the data.

import { cleanup, render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import type { ReactNode } from 'react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { TauriInternals } from '../../../host/tauri'
import type { TurnPart } from '../../../chat/useChatSession'
import { LanguageProvider } from '../../../i18n/LanguageProvider'
import type { LanguageEnvironment } from '../../../i18n/language'
import { TurnPartsList } from '../ChatPage'

const environment: LanguageEnvironment = {
  initialLanguage: () => 'zh-CN',
  storage: { load: async () => undefined, save: async () => undefined },
  apply: () => undefined,
}
const wrap = (node: ReactNode) => <LanguageProvider environment={environment}>{node}</LanguageProvider>

const RUN = 'pi-1:r1'

function call(
  seq: number,
  name: string,
  args = '',
  ok: boolean | null = true,
  output = '',
  durationMs?: number | null,
): TurnPart {
  return {
    kind: 'tool',
    key: `${RUN}:${seq}`,
    tool: { id: `${RUN}:${seq}`, name, args, ok, output, ...(durationMs !== undefined ? { durationMs } : {}) },
  }
}

/** The control that opens a row or a group; a group also has step buttons. */
function head(row: HTMLElement): HTMLElement {
  const control = row.querySelector<HTMLElement>('.chat-activity-panel-head, .chat-activity-row-head')
  if (!control) throw new Error('row has no head')
  return control
}

/** The calls of one row, in the order they ran. */
function targets(row: HTMLElement): string[] {
  return [...row.querySelectorAll('.chat-activity-step-target')].map((node) => node.textContent ?? '')
}

beforeEach(() => {
  window.localStorage.clear()
  document.documentElement.lang = 'zh-CN'
})

afterEach(() => {
  cleanup()
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
})

describe('a live turn folds adjacent calls', () => {
  it('draws three neighbouring calls as one row and unfolds them in order', async () => {
    const parts = [
      call(1, 'bash', 'git status', true, 'clean'),
      call(2, 'bash', 'npm run build', true, 'built'),
      call(3, 'bash', 'npm run package', true, 'packaged'),
    ]
    render(wrap(<TurnPartsList live parts={parts} />))

    // Collapsed: one line, and none of the calls is in the DOM as a row.
    const group = screen.getByTestId('chat-activity-group')
    expect(group).toHaveTextContent('执行了 3 条命令')
    expect(screen.queryAllByTestId('chat-live-tool')).toHaveLength(0)

    await userEvent.click(head(group))
    const open = screen.getByTestId('chat-activity-group')
    expect(open).toHaveAttribute('data-open', 'true')
    expect(targets(open)).toEqual(['git status', 'npm run build', 'npm run package'])
    const steps = within(open).getAllByTestId('chat-live-tool')
    expect(steps.map((step) => step.dataset.status)).toEqual(['ok', 'ok', 'ok'])

    // And back to the single line the transcript normally shows.
    await userEvent.click(head(open))
    expect(screen.getByTestId('chat-activity-group')).toHaveAttribute('data-open', 'false')
    expect(screen.queryAllByTestId('chat-live-tool')).toHaveLength(0)
  })

  it('keeps two reads of one path as two calls that open independently', async () => {
    const parts = [
      call(1, 'read', '{"path":"src/main.tsx"}', true, 'first read'),
      call(2, 'read', '{"path":"src/main.tsx"}', true, 'second read'),
    ]
    render(wrap(<TurnPartsList live parts={parts} />))
    await userEvent.click(head(screen.getByTestId('chat-activity-group')))

    const group = screen.getByTestId('chat-activity-group')
    expect(group).toHaveTextContent('读取文件 2 次')
    // Two calls, one file name: the path is not the identity of the row.
    expect(targets(group)).toEqual(['main.tsx', 'main.tsx'])
    const steps = within(group).getAllByTestId('chat-live-tool')
    expect(steps).toHaveLength(2)

    await userEvent.click(within(steps[0]).getByRole('button'))
    expect(within(steps[0]).getByTestId('chat-tool-detail')).toHaveTextContent('first read')
    // Opening the first says nothing about the second.
    expect(within(steps[1]).queryByTestId('chat-tool-detail')).toBeNull()
    expect(within(steps[1]).getByRole('button')).toHaveAttribute('aria-expanded', 'false')
  })

  it('opens a lone call straight into its output, without a list in between', async () => {
    render(wrap(<TurnPartsList live parts={[call(1, 'read', '{"path":"docs/mt06-package.md"}', true, 'the package')]} />))

    expect(screen.queryByTestId('chat-activity-group')).toBeNull()
    const row = screen.getByTestId('chat-live-tool')
    expect(targets(row.parentElement as HTMLElement)).toEqual(['mt06-package.md'])
    // No `<ol>` between the row and its detail: one call is one level.
    expect(document.querySelector('.chat-activity-steps')).toBeNull()
    expect(within(row).queryByTestId('chat-tool-detail')).toBeNull()

    await userEvent.click(within(row).getByRole('button'))
    expect(within(row).getByTestId('chat-tool-detail')).toHaveTextContent('the package')
  })

  it('keeps an open group and its open call through the next call arriving', async () => {
    const first = [call(1, 'bash', 'git status', true, 'clean')]
    const view = render(wrap(<TurnPartsList live parts={first} />))
    await userEvent.click(within(screen.getByTestId('chat-live-tool')).getByRole('button'))
    expect(within(screen.getByTestId('chat-live-tool')).getByTestId('chat-tool-detail')).toHaveTextContent(
      'clean',
    )

    view.rerender(wrap(<TurnPartsList live parts={[...first, call(2, 'bash', 'npm run build', true, 'built')]} />))

    // The row became a group; the reader keeps reading what they opened.
    const group = screen.getByTestId('chat-activity-group')
    expect(group).toHaveAttribute('data-open', 'true')
    expect(targets(group)).toEqual(['git status', 'npm run build'])
    const steps = within(group).getAllByTestId('chat-live-tool')
    expect(within(steps[0]).getByTestId('chat-tool-detail')).toHaveTextContent('clean')
    expect(within(steps[1]).queryByTestId('chat-tool-detail')).toBeNull()
  })

  it('lifts a failed call out of the row without counting it there', async () => {
    const parts = [
      call(1, 'read', '{"path":"a.md"}', true, 'a'),
      call(2, 'read', '{"path":"b.md"}', true, 'b'),
      call(3, 'bash', 'cargo build', false, 'error: missing crate', 20),
      call(4, 'read', '{"path":"c.md"}', true, 'c'),
    ]
    render(wrap(<TurnPartsList live parts={parts} />))

    const group = screen.getByTestId('chat-activity-group')
    // The two reads on the left of the failure, and only those.
    expect(group).toHaveTextContent('读取文件 2 次')

    // The failure is readable without opening anything.
    const failed = screen.getAllByTestId('chat-live-tool').find((row) => row.dataset.status === 'failed')
    expect(failed).not.toBeUndefined()
    const failedStatus = within(failed as HTMLElement).getByTestId('chat-tool-status')
    expect(failedStatus).toHaveTextContent('20ms')
    expect(failedStatus.querySelector('[data-icon]')).toHaveAttribute('data-icon', 'xCircle')
    expect(failedStatus).not.toHaveTextContent('工具失败')
    expect(within(failed as HTMLElement).getByText('cargo build')).toBeInTheDocument()

    await userEvent.click(head(group))
    const open = screen.getByTestId('chat-activity-group')
    expect(within(open).getAllByTestId('chat-live-tool')).toHaveLength(2)
    // Four calls, four rows: one was folded into the group, none lost.
    expect(screen.getAllByTestId('chat-live-tool')).toHaveLength(4)
  })

  it('shows reasoning as a live ticker and drops it once work moves on', () => {
    const thinking = (text: string): TurnPart => ({ kind: 'thinking', key: `${RUN}:think`, text })
    const view = render(wrap(<TurnPartsList live parts={[thinking('先看目录')]} />))

    // While it streams the reasoning is a visible line-scrolling ticker.
    const ticker = screen.getByTestId('chat-live-thinking')
    expect(ticker).toHaveTextContent('正在思考')
    expect(ticker).toHaveTextContent('4 字')
    expect(within(ticker).getByTestId('chat-live-thinking-lines')).toHaveTextContent('先看目录')

    // The next delta grows the tape.
    view.rerender(wrap(<TurnPartsList live parts={[thinking('先看目录，然后读文件')]} />))
    const still = screen.getByTestId('chat-live-thinking')
    expect(within(still).getByTestId('chat-live-thinking-lines')).toHaveTextContent(
      '先看目录，然后读文件',
    )

    // A tool call ends the thinking burst, and the ticker leaves the document.
    view.rerender(
      wrap(<TurnPartsList live parts={[thinking('先看目录'), call(2, 'read', '{"path":"a.md"}', true, 'a')]} />),
    )
    expect(screen.queryByTestId('chat-live-thinking')).toBeNull()
  })

  it('never calls the host, however often a row is opened', async () => {
    const invoke = vi.fn(async () => null) as unknown as TauriInternals['invoke']
    ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ = {
      invoke,
    }
    const parts = [
      call(1, 'bash', 'git status', true, 'clean'),
      call(2, 'bash', 'npm run build', true, 'built'),
      call(3, 'bash', 'npm run package', null, ''),
    ]
    render(wrap(<TurnPartsList live parts={parts} />))

    for (let round = 0; round < 10; round += 1) {
      await userEvent.click(head(screen.getByTestId('chat-activity-group')))
      await userEvent.click(head(screen.getByTestId('chat-activity-group')))
    }

    // Twenty toggles, and the transcript is still only a drawing of the ledger.
    expect(invoke).not.toHaveBeenCalled()
  })

  it('copies the whole output from the second layer', async () => {
    const writeText = vi.fn(async () => undefined)
    Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true })
    const output = 'line one\nline two: D:/project/anvil-wt/chat-wt-a with more text than a row'
    const parts = [call(1, 'bash', 'npm run build', true, output), call(2, 'bash', 'ls', true, 'a b c')]
    render(wrap(<TurnPartsList live parts={parts} />))
    await userEvent.click(head(screen.getByTestId('chat-activity-group')))

    const step = within(screen.getByTestId('chat-activity-group')).getAllByTestId('chat-live-tool')[0]
    await userEvent.click(within(step).getByRole('button'))
    await userEvent.click(within(step).getByTestId('chat-tool-copy'))

    // The fold never shortens what the clipboard gets.
    expect(writeText).toHaveBeenCalledWith(output)
  })
})
