// The turn after it ends: one summary line where the process rows were.
//
// A finished turn used to keep every card it produced while running. It now
// folds one contiguous stretch of reasoning and calls into a single row that
// opens into the same ordered steps, and a turn the ledger cannot vouch for
// keeps the cards it had. These tests pin what a reader depends on: the counts
// on the line come from the calls, nothing is dropped or reordered by folding,
// the row the reader opened while the turn ran is still open afterwards, and
// opening one costs no host call.

import { cleanup, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { AppRoutes } from '../../../App'
import type { TauriInternals } from '../../../host/tauri'
import type { RunStatus, SessionDetail, SessionEvent, SessionSummary } from '../../../chat/client'
import type { TurnPart } from '../../../chat/useChatSession'
import { LanguageProvider } from '../../../i18n/LanguageProvider'
import type { LanguageEnvironment } from '../../../i18n/language'
import type { Language } from '../../../i18n/catalogue'
import { TurnPartsList, restoreActivityFocus, selectionInActivity } from '../ChatPage'
import { runPhase } from '../turnActivity'
import { useActivityDisclosure } from '../useActivityDisclosure'

const RUN = 'pi-1:r1'

const environment = (language: Language): LanguageEnvironment => ({
  initialLanguage: () => language,
  storage: { load: async () => undefined, save: async () => undefined },
  apply: () => undefined,
})
const ZH = environment('zh-CN')
const EN = environment('en-US')

/**
 * One turn on its own page, with the disclosure store the page owns.
 *
 * The store lives in this component, not in the list, so re-rendering the same
 * turn with another status is exactly what the page does when a run settles.
 * The phase is derived the way the page derives it — from the run's stored
 * status — so the mapping is part of what these tests exercise.
 */
function Turn({
  parts,
  status,
  language = 'zh-CN',
}: {
  parts: TurnPart[]
  status?: RunStatus | 'unknown'
  language?: Language
}) {
  const disclosure = useActivityDisclosure('settled-test')
  return (
    <LanguageProvider environment={language === 'en-US' ? EN : ZH}>
      <div
        data-testid="scroller"
        data-run={RUN}
        tabIndex={0}
        style={{ overflow: 'auto', height: '200px' }}
      >
        <TurnPartsList parts={parts} phase={runPhase(status)} disclosure={disclosure} />
      </div>
    </LanguageProvider>
  )
}

function thinking(seq: number, text = '检查本地构建配置'): TurnPart {
  return { kind: 'thinking', key: `${RUN}:${seq}`, text }
}

function call(
  seq: number,
  name: string,
  args = '',
  ok: boolean | null = true,
  output = '',
  images?: { data: string; mimeType: string }[],
  durationMs?: number | null,
): TurnPart {
  return {
    kind: 'tool',
    key: `${RUN}:${seq}`,
    tool: {
      id: `${RUN}:${seq}`,
      name,
      args,
      ok,
      output,
      ...(images ? { images } : {}),
      ...(durationMs !== undefined ? { durationMs } : {}),
    },
  }
}

function prose(seq: number, text: string): TurnPart {
  return { kind: 'text', key: `${RUN}:${seq}`, text }
}

/** The worked example from the design: reason, read twice, reason, run three. */
function fullTurn(): TurnPart[] {
  return [
    thinking(1, '检查本地构建配置'),
    call(2, 'read', '{"path":"mt06-package.md"}', true, 'first read'),
    call(3, 'read', '{"path":"mt06-package.md"}', true, 'second read'),
    thinking(4, '准备构建'),
    call(5, 'bash', 'git status --short', true, 'clean'),
    call(6, 'bash', 'npm run build', true, 'built'),
    call(7, 'bash', 'npm run package', true, 'packaged'),
    prose(8, '安装包已生成。'),
  ]
}

/** The control that opens a row, a group or a step. */
function head(row: HTMLElement): HTMLElement {
  const control = row.querySelector<HTMLElement>(
    '.chat-activity-panel-head, .chat-activity-row-head, .chat-activity-step-row',
  )
  if (!control) throw new Error('row has no head')
  return control
}

/** Every step inside an open group, in the order they ran. */
function steps(): HTMLElement[] {
  return [...document.querySelectorAll<HTMLElement>('.chat-activity-step')]
}

beforeEach(() => {
  window.localStorage.clear()
  document.documentElement.lang = 'zh-CN'
})

afterEach(() => {
  cleanup()
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
})

describe('a status becomes a phase', () => {
  it('only trusts an explicit completed', () => {
    expect(runPhase('running')).toBe('live')
    expect(runPhase('completed')).toBe('completed')
    expect(runPhase('aborted')).toBe('aborted')
    expect(runPhase('failed')).toBe('failed')
    expect(runPhase(undefined)).toBe('unverified')
    expect(runPhase('unknown')).toBe('unverified')
    // A row from a build that wrote something this one has never heard of.
    expect(runPhase('half-done' as 'completed')).toBe('unverified')
  })
})

describe('a settled turn folds into one summary (A01)', () => {
  it('keeps reasoning as collapsed rows and folds the calls into summaries', async () => {
    render(<Turn parts={fullTurn()} status="completed" />)

    // Reasoning is always a collapsed row of its own; the tool calls around it
    // fold into summary rows, with no step rendered before a row is opened.
    expect(screen.getAllByTestId('chat-activity-thinking')).toHaveLength(2)
    expect(screen.getAllByTestId('chat-activity-summary')).toHaveLength(2)
    expect(screen.queryAllByTestId('chat-activity-tool')).toHaveLength(0)
    expect(screen.getByTestId('chat-live-text')).toHaveTextContent('安装包已生成。')
    expect(screen.getAllByTestId('chat-live-text')).toHaveLength(1)

    for (const summary of screen.getAllByTestId('chat-activity-summary')) {
      await userEvent.click(head(summary))
    }

    expect(steps().map((step) => step.dataset.activityKey)).toEqual([
      `${RUN}:2`,
      `${RUN}:3`,
      `${RUN}:5`,
      `${RUN}:6`,
      `${RUN}:7`,
    ])
    const calls = screen.getAllByTestId('chat-activity-tool')
    expect(calls.map((step) => step.dataset.status)).toEqual(['ok', 'ok', 'ok', 'ok', 'ok'])
    expect(screen.queryByTestId('chat-live-thinking')).toBeNull()
  })

  it('says only what the calls can prove', async () => {
    render(<Turn parts={fullTurn()} status="completed" />)
    const summaries = screen.getAllByTestId('chat-activity-summary')
    expect(summaries[0]).toHaveTextContent('读取文件 2 次')
    expect(summaries[1]).toHaveTextContent('执行了 3 条命令')

    await userEvent.click(head(summaries[0]))
    // Elapsed time is allowed; tokens, diffs and file counts are not.
    const text = screen.getByTestId('scroller').textContent ?? ''
    expect(text).not.toMatch(/token/i)
    expect(text).not.toMatch(/[+−]\s?\d/)
    expect(text).not.toMatch(/个文件/)
    expect(text).not.toMatch(/工具失败|执行中|结果未知/)
  })

  it('keeps text out of the summary and between the groups', async () => {
    const parts = [
      prose(1, '正文 A'),
      call(2, 'read', '{"path":"a.md"}', true, 'a'),
      call(3, 'read', '{"path":"b.md"}', true, 'b'),
      prose(4, '正文 B'),
      call(5, 'bash', 'git status', true, 'clean'),
      call(6, 'bash', 'ls', true, 'src'),
      call(7, 'bash', 'pwd', true, 'D:/'),
      prose(8, '正文 C'),
    ]
    render(<Turn parts={parts} status="completed" />)

    const blocks = [...screen.getByTestId('chat-turn-parts').children].map(
      (node) => (node as HTMLElement).dataset.testid ?? '',
    )
    expect(blocks).toEqual([
      'chat-live-text',
      'chat-activity-summary',
      'chat-live-text',
      'chat-activity-summary',
      'chat-live-text',
    ])
    const summaries = screen.getAllByTestId('chat-activity-summary')
    expect(summaries[0]).toHaveTextContent('读取文件 2 次')
    expect(summaries[1]).toHaveTextContent('执行了 3 条命令')
  })
})

describe('a call that has to stay visible', () => {
  it('keeps a failed call inside the summary and states how many failed', async () => {
    const parts = [
      call(1, 'read', '{"path":"a.md"}', true, 'a'),
      call(2, 'read', '{"path":"b.md"}', true, 'b'),
      call(3, 'bash', 'cargo build', false, 'error: missing crate', undefined, 20),
    ]
    render(<Turn parts={parts} status="completed" />)

    const summary = screen.getByTestId('chat-activity-summary')
    // The failed command is counted in the total and named as failed; it is not
    // a separate card outside the row.
    expect(summary).toHaveTextContent('读取文件 2 次，执行了 1 条命令 · 其中 1 条失败')
    expect(screen.queryByTestId('chat-live-tool')).toBeNull()

    await userEvent.click(head(summary))
    expect(screen.getAllByTestId('chat-activity-tool')).toHaveLength(3)
    const failed = screen
      .getAllByTestId('chat-activity-tool')
      .find((row) => row.dataset.activityKey === `${RUN}:3`) as HTMLElement
    expect(failed.dataset.status).toBe('failed')
    const failedStatus = within(failed).getByTestId('chat-tool-status')
    expect(failedStatus).toHaveTextContent('20ms')
    expect(failedStatus.querySelector('[data-icon]')).toHaveAttribute('data-icon', 'xCircle')
    expect(failedStatus).not.toHaveTextContent('工具失败')
  })

  it('keeps the pictures of an image result visible while the text is folded', () => {
    const png = 'aGVsbG8='
    const parts = [
      call(1, 'bash', 'git status', true, 'clean'),
      call(2, 'bash', 'screenshot', true, 'saved', [{ data: png, mimeType: 'image/png' }]),
      call(3, 'bash', 'ls', true, 'src'),
    ]
    render(<Turn parts={parts} status="completed" />)
    // Each call on its own is one step, and the picture keeps its own card:
    // an image never hides behind a row, folded or not.
    expect(screen.getAllByTestId('chat-activity-tool')).toHaveLength(2)
    expect(screen.getAllByTestId('chat-live-tool')).toHaveLength(1)
    const images = screen.getByTestId('chat-tool-images')
    expect(images.querySelector('img')).toHaveAttribute('src', `data:image/png;base64,${png}`)
  })
})

describe('a call that stays outside a group', () => {
  /** The failure the desktop review caught: a whole argument object on the row. */
  const COMMAND = 'cd /d/anvil-temp/chatact-proj && node -e "throw new Error(\'boom\')" 2>&1'
  const BOOM_ARGS = JSON.stringify({ command: COMMAND })
  const PNG = 'aGVsbG8='

  function outsideTurn(): TurnPart[] {
    return [
      call(1, 'bash', 'git status --short', true, 'clean'),
      call(2, 'bash', 'npm run build', true, 'built'),
      call(3, 'bash', BOOM_ARGS, null, ''),
      call(4, 'bash', 'screenshot', true, 'saved', [{ data: PNG, mimeType: 'image/png' }]),
    ]
  }

  const argOf = (card: HTMLElement): HTMLElement => card.querySelector('.chat-tool-arg') as HTMLElement
  const card = (status: string): HTMLElement =>
    screen.getAllByTestId('chat-live-tool').find((row) => row.dataset.status === status) as HTMLElement

  it('is titled by what it ran, not by its arguments (A05)', async () => {
    render(<Turn parts={outsideTurn()} status="completed" />)

    // An unresolved call stays a card of its own, and the line is the command's
    // first line: the JSON around it belongs in the detail, not the transcript.
    const failed = card('unknown')
    expect(argOf(failed).textContent).toBe(COMMAND)
    // Nor does the hover title carry what the row refuses to print.
    expect(argOf(failed)).toHaveAttribute('title', COMMAND)
    expect(failed.textContent).not.toContain('{"command"')

    // Nothing was shortened in the detail: the whole argument text is there.
    expect(within(failed).queryByTestId('chat-tool-detail')).toBeNull()
    await userEvent.click(within(failed).getByRole('button'))
    expect(failed.querySelector('.chat-tool-body')?.textContent).toBe(BOOM_ARGS)

    // A picture still keeps its own card, titled the same way.
    const shot = card('ok')
    expect(argOf(shot).textContent).toBe('screenshot')
    expect(within(shot).getByTestId('chat-tool-images').querySelector('img')).toHaveAttribute(
      'src',
      `data:image/png;base64,${PNG}`,
    )
  })

  it('keeps the untouched card when the ledger cannot vouch for the turn', () => {
    render(<Turn parts={outsideTurn()} />)

    // `unverified` is the old path for old ledgers: it draws the arguments it
    // has always drawn, byte for byte, and this task must not reach it.
    expect(screen.getAllByTestId('chat-live-tool').map((row) => argOf(row).textContent)).toEqual([
      'git status --short',
      'npm run build',
      BOOM_ARGS,
      'screenshot',
    ])
    expect(argOf(card('unknown'))).toHaveAttribute('title', BOOM_ARGS)
  })
})

describe('the icon of a card outside a group', () => {
  it('draws a command call with the terminal, not a file', () => {
    render(
      <Turn
        parts={[
          call(1, 'read', '{"path":"a.md"}', true, 'a'),
          call(2, 'bash', 'cargo build', null, ''),
        ]}
        status="completed"
      />,
    )
    const card = screen.getByTestId('chat-live-tool')
    expect(card).toHaveTextContent('cargo build')
    // The same shape the step rows use for this call: a card that says
    // "running cargo build" must not wear the file icon a read has.
    expect(card.querySelector('.chat-tool-icon')).toHaveAttribute('data-icon', 'terminal')
  })

  it('keeps the untouched name and still tells the truth about the icon', () => {
    render(<Turn parts={[call(1, 'bash', 'git status', true, 'clean')]} />)
    const card = screen.getByTestId('chat-live-tool')
    // The row itself is the old path's: its own name, byte for byte.
    expect(card.querySelector('.chat-tool-name')).toHaveTextContent('bash')
    expect(card.querySelector('.chat-tool-icon')).toHaveAttribute('data-icon', 'terminal')
  })
})

describe('the copy control of an opened step', () => {
  it('is drawn with no hover, and copies exactly what it copied before', async () => {
    const writeText = vi.fn(async () => undefined)
    Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true })
    const parts = [call(1, 'bash', 'git status', true, 'clean'), call(2, 'bash', 'ls', true, '')]
    render(<Turn parts={parts} status="completed" />)
    await userEvent.click(head(screen.getByTestId('chat-activity-summary')))
    const [first, second] = screen.getAllByTestId('chat-activity-tool')
    await userEvent.click(head(first))

    // The stylesheet reveals this button through `.chat-activity-step-body
    // .chat-copy-btn`; if either class stops being drawn the rule stops
    // matching and the control goes back to waiting for a hover.
    const copy = within(first).getByTestId('chat-tool-copy')
    expect(copy).toHaveClass('chat-copy-btn')
    expect(copy.closest('.chat-activity-step-body')).not.toBeNull()

    await userEvent.click(copy)
    expect(writeText).toHaveBeenCalledWith('clean')

    // A call that printed nothing still hands over its arguments.
    await userEvent.click(head(second))
    await userEvent.click(within(second).getByTestId('chat-tool-copy'))
    expect(writeText).toHaveBeenLastCalledWith('ls')
  })
})

describe('a turn that did not succeed', () => {
  const done = [call(1, 'bash', 'a', true), call(2, 'bash', 'b', true), call(3, 'bash', 'c', true)]

  it('never uses the finished wording for an aborted turn', () => {
    render(<Turn parts={done} status="aborted" />)
    const label = screen.getByTestId('chat-activity-summary').textContent ?? ''
    expect(label).toContain('命令 3 次')
    expect(label).not.toContain('执行了')
  })

  it('never uses the finished wording for a failed turn, in either language', () => {
    render(<Turn parts={done} status="failed" />)
    expect(screen.getByTestId('chat-activity-summary')).toHaveTextContent('命令 3 次')
    expect(screen.getByTestId('chat-activity-summary')).not.toHaveTextContent('执行了')

    cleanup()
    render(<Turn parts={done} status="failed" language="en-US" />)
    expect(screen.getByTestId('chat-activity-summary')).toHaveTextContent('3 command calls')
    expect(screen.getByTestId('chat-activity-summary')).not.toHaveTextContent('Ran')

    // The same calls in a completed turn are what the neutral wording is for.
    cleanup()
    render(<Turn parts={done} status="completed" language="en-US" />)
    expect(screen.getByTestId('chat-activity-summary')).toHaveTextContent('Ran 3 commands')
  })

  it('leaves an unresolved call out of the row and shows it as a card', () => {
    const parts = [
      call(1, 'read', '{"path":"a.md"}', true, 'a', undefined, 487),
      call(2, 'bash', 'sleep 900', null),
    ]
    render(<Turn parts={parts} status="aborted" />)
    // No result, and the turn is over: the call is unknown, not running.
    const card = screen.getByTestId('chat-live-tool')
    expect(card.dataset.status).toBe('unknown')
    const unknownStatus = within(card).getByTestId('chat-tool-status')
    expect(unknownStatus).toHaveTextContent('')
    expect(unknownStatus.querySelector('[data-icon]')).toHaveAttribute('data-icon', 'help')
    expect(unknownStatus).not.toHaveTextContent('结果未知')
    // The read before it is a step of its own, and says nothing about running.
    const step = screen.getByTestId('chat-activity-tool')
    expect(step.dataset.status).toBe('ok')
    const stepStatus = within(step).getByTestId('chat-tool-status')
    expect(stepStatus).toHaveTextContent('487ms')
    expect(stepStatus.querySelector('[data-icon]')).toHaveAttribute('data-icon', 'check')
    expect(stepStatus).not.toHaveTextContent('完成')
  })
})

describe('the reader keeps what they opened', () => {
  it('stays open when the live group becomes a summary with a new key', async () => {
    const parts = [thinking(1), call(2, 'bash', 'git status', true, 'clean'), call(3, 'bash', 'ls', true, 'src')]
    // Live: the reasoning is a row of its own, the two calls one group keyed by
    // the first call.
    const live = render(<Turn parts={parts} status="running" />)
    await userEvent.click(head(screen.getByTestId('chat-activity-group')))
    const opened = within(screen.getByTestId('chat-activity-group')).getAllByTestId('chat-live-tool')
    expect(opened).toHaveLength(2)
    await userEvent.click(within(opened[0]).getByRole('button'))
    expect(within(opened[0]).getByTestId('chat-tool-detail')).toHaveTextContent('clean')

    // Settled: the reasoning joins the group, so its key is now the reasoning's
    // key. The reader's choice follows the members, and the call they opened is
    // still open inside it.
    live.rerender(<Turn parts={parts} status="completed" />)
    const settled = screen.getByTestId('chat-activity-summary')
    expect(settled).toHaveAttribute('data-open', 'true')
    const steps = within(settled).getAllByTestId('chat-activity-tool')
    expect(steps).toHaveLength(2)
    expect(within(steps[0]).getByTestId('chat-tool-detail')).toHaveTextContent('clean')
    expect(within(steps[1]).queryByTestId('chat-tool-detail')).toBeNull()
  })

  it('keeps a call the reader opened when they had closed its group', async () => {
    const parts = [thinking(1), call(2, 'bash', 'git status', true, 'clean'), call(3, 'bash', 'ls', true, 'src')]
    const live = render(<Turn parts={parts} status="running" />)
    // While live the two calls share a group; open it, open only the second
    // call, then close the group again: the group's choice is the last word.
    await userEvent.click(head(screen.getByTestId('chat-activity-group')))
    const opened = within(screen.getByTestId('chat-activity-group')).getAllByTestId('chat-live-tool')
    await userEvent.click(within(opened[1]).getByRole('button'))
    await userEvent.click(head(screen.getByTestId('chat-activity-group')))

    live.rerender(<Turn parts={parts} status="completed" />)
    const settled = screen.getByTestId('chat-activity-summary')
    expect(settled).toHaveAttribute('data-open', 'false')

    // Reopening the summary restores the member's own choice.
    await userEvent.click(head(settled))
    const steps = within(screen.getByTestId('chat-activity-summary')).getAllByTestId('chat-activity-tool')
    expect(head(steps[1])).toHaveAttribute('aria-expanded', 'true')
    expect(head(steps[0])).toHaveAttribute('aria-expanded', 'false')
  })

  it('starts folded on a turn nobody has opened yet', () => {
    render(<Turn parts={fullTurn()} status="completed" />)
    const summaries = screen.getAllByTestId('chat-activity-summary')
    for (const summary of summaries) {
      expect(summary).toHaveAttribute('data-open', 'false')
      expect(head(summary)).toHaveAttribute('aria-expanded', 'false')
    }
    expect(document.querySelectorAll('.chat-activity-step')).toHaveLength(0)
  })

  it('opens and closes twenty times without a single host call', async () => {
    const invoke = vi.fn(async () => null) as unknown as TauriInternals['invoke']
    ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ = {
      invoke,
    }
    render(<Turn parts={fullTurn()} status="completed" />)
    const summary = screen.getAllByTestId('chat-activity-summary')[0]
    for (let round = 0; round < 10; round += 1) {
      await userEvent.click(head(summary))
      await userEvent.click(head(summary))
    }
    expect(invoke).not.toHaveBeenCalled()
  })
})

describe('a turn the ledger cannot vouch for', () => {
  it('keeps the independent cards it has', () => {
    const parts = [
      thinking(1, '先看目录'),
      call(2, 'read', '{"path":"a.md"}', true, 'a'),
      call(3, 'bash', 'cargo build', false, 'error'),
    ]
    render(<Turn parts={parts} />)

    // No summary, no group, and no settled reasoning: the cards are all that
    // is left of a turn the ledger cannot vouch for.
    expect(screen.queryByTestId('chat-activity-summary')).toBeNull()
    expect(screen.queryByTestId('chat-activity-group')).toBeNull()
    expect(screen.queryByTestId('chat-live-thinking')).toBeNull()
    const cards = screen.getAllByTestId('chat-live-tool')
    expect(cards.map((card) => card.dataset.status)).toEqual(['ok', 'failed'])
    expect(cards[0]).toHaveTextContent('a.md')
    expect(screen.queryAllByTestId('chat-live-text')).toHaveLength(0)
  })
})

describe('two calls to one file', () => {
  it('keeps both steps, each opening on its own', async () => {
    const parts = [
      call(1, 'read', '{"path":"src/main.tsx"}', true, 'first read'),
      call(2, 'read', '{"path":"src/main.tsx"}', true, 'second read'),
    ]
    render(<Turn parts={parts} status="completed" />)
    await userEvent.click(head(screen.getByTestId('chat-activity-summary')))

    const [first, second] = screen.getAllByTestId('chat-activity-tool')
    expect(within(first).getByText('main.tsx')).toBeInTheDocument()
    expect(within(second).getByText('main.tsx')).toBeInTheDocument()

    await userEvent.click(within(first).getByRole('button'))
    expect(within(first).getByTestId('chat-tool-detail')).toHaveTextContent('first read')
    expect(within(second).queryByTestId('chat-tool-detail')).toBeNull()
    expect(within(second).getByRole('button')).toHaveAttribute('aria-expanded', 'false')

    await userEvent.click(within(second).getByRole('button'))
    expect(within(second).getByTestId('chat-tool-detail')).toHaveTextContent('second read')
    // Opening the second says nothing about the first.
    expect(within(first).getByTestId('chat-tool-detail')).toHaveTextContent('first read')
  })
})

describe('a long turn', () => {
  it('folds a hundred calls into one row that still opens to a hundred steps (A13)', async () => {
    const parts: TurnPart[] = []
    for (let index = 1; index <= 100; index += 1) {
      parts.push(call(index, 'bash', `run ${index}`, true, `out ${index}`))
    }
    const started = performance.now()
    render(<Turn parts={parts} status="completed" />)
    expect(screen.getAllByTestId('chat-activity-summary')).toHaveLength(1)
    expect(screen.getByTestId('chat-turn-parts').children).toHaveLength(1)

    await userEvent.click(head(screen.getByTestId('chat-activity-summary')))
    expect(screen.getAllByTestId('chat-activity-tool')).toHaveLength(100)
    expect(steps()).toHaveLength(100)
    expect(steps()[0].dataset.activityKey).toBe(`${RUN}:1`)
    expect(steps()[99].dataset.activityKey).toBe(`${RUN}:100`)
    // A generous ceiling: this asserts "no layout blow-up", not a stopwatch.
    expect(performance.now() - started).toBeLessThan(2000)
  })
})

describe('settling does not move the reader', () => {
  it('leaves scrollTop and the viewport alone when a live turn settles', () => {
    const scrollIntoView = vi.fn()
    Object.defineProperty(Element.prototype, 'scrollIntoView', {
      value: scrollIntoView,
      configurable: true,
    })
    const focus = vi.spyOn(HTMLElement.prototype, 'focus')
    const live = render(<Turn parts={fullTurn()} status="running" />)
    const scroller = screen.getByTestId('scroller')
    scroller.scrollTop = 40

    live.rerender(<Turn parts={fullTurn()} status="completed" />)
    expect(scroller.scrollTop).toBe(40)
    expect(scrollIntoView).not.toHaveBeenCalled()
    // Focus belongs to the reader here: the handoff only runs from the page,
    // and only for a row that had it.
    expect(focus).not.toHaveBeenCalled()
    focus.mockRestore()
  })
})

describe('focus after the rows are replaced', () => {
  /** A settled turn with the summary open, so both kinds of row exist. */
  async function renderOpenTurn() {
    render(<Turn parts={fullTurn()} status="completed" />)
    const summaries = screen.getAllByTestId('chat-activity-summary')
    for (const summary of summaries) await userEvent.click(head(summary))
    return summaries[0]
  }

  it('lands on the same step when it is still on screen', async () => {
    await renderOpenTurn()
    const scroller = screen.getByTestId('scroller')
    const step = screen
      .getAllByTestId('chat-activity-tool')
      .find((row) => row.dataset.activityKey === `${RUN}:2`) as HTMLElement

    expect(restoreActivityFocus(scroller, RUN, `${RUN}:2`, true)).toBe(true)
    expect(document.activeElement).toBe(head(step))
  })

  it('falls back to the first row of the turn when the one it held is folded away', () => {
    render(<Turn parts={fullTurn()} status="completed" />)
    const scroller = screen.getByTestId('scroller')
    const first = scroller.querySelector<HTMLElement>('[data-activity-key]')!
    expect(restoreActivityFocus(scroller, RUN, `${RUN}:99`)).toBe(true)
    expect(document.activeElement).toBe(head(first))
  })

  it('keeps the selection the reader is holding instead of taking focus', async () => {
    await renderOpenTurn()
    const scroller = screen.getByTestId('scroller')
    const summary = screen.getAllByTestId('chat-activity-summary')[0]
    const range = document.createRange()
    range.selectNodeContents(summary)
    const selection = window.getSelection()
    selection?.removeAllRanges()
    selection?.addRange(range)
    expect(selectionInActivity(scroller)).toBe(true)

    expect(restoreActivityFocus(scroller, RUN, `${RUN}:1`)).toBe(false)
    expect(document.activeElement).toBe(document.body)
    selection?.removeAllRanges()
  })

  it('does not steal focus the reader moved somewhere else', async () => {
    await renderOpenTurn()
    const scroller = screen.getByTestId('scroller')
    const composer = document.createElement('button')
    document.body.append(composer)
    composer.focus()

    expect(restoreActivityFocus(scroller, RUN, `${RUN}:1`)).toBe(false)
    expect(document.activeElement).toBe(composer)
    composer.remove()
  })

  it('ignores a selection outside the process rows', async () => {
    await renderOpenTurn()
    const scroller = screen.getByTestId('scroller')
    const answer = screen.getByTestId('chat-live-text')
    const range = document.createRange()
    range.selectNodeContents(answer)
    const selection = window.getSelection()
    selection?.removeAllRanges()
    selection?.addRange(range)

    expect(selectionInActivity(scroller)).toBe(false)
    selection?.removeAllRanges()
  })
})

/**
 * A host that runs one turn of two calls and then stores it as completed.
 *
 * Only the parts of the protocol this page touches: the catalog to enable the
 * composer, the session it opens, the ledger of the turn, and the detail the
 * page reads back once the run is over.
 */
function installSettlingHost() {
  const summary = (): SessionSummary => ({
    id: 'pi-1',
    runtimeId: 'pi',
    title: 'host test',
    status: 'idle',
    nativeId: 'native-1',
    model: 'auto/gpt-5.6-sol',
    projectPath: 'D:/project',
    pinned: false,
    archived: false,
    messageCount: 0,
    parentId: '',
    branchAt: 0,
    createdAt: '2026-11-13T00:00:00Z',
    updatedAt: '2026-11-13T00:00:00Z',
    preview: '',
  })
  const event = (seq: number, kind: SessionEvent['kind'], payload: Record<string, unknown>): SessionEvent => ({
    sessionId: 'pi-1',
    runId: 'pi-1:r1',
    seq,
    kind,
    at: '2026-11-13T00:00:00Z',
    payload,
  })
  const ledger = [
    event(1, 'turn_started', { prompt: 'run it' }),
    event(2, 'tool_call', { tool: 'bash', args: 'git status' }),
    event(3, 'tool_result', { tool: 'bash', ok: true, output: 'clean' }),
    event(4, 'tool_call', { tool: 'bash', args: 'ls' }),
    event(5, 'tool_result', { tool: 'bash', ok: true, output: 'src' }),
  ]
  const detail = (): SessionDetail => ({
    session: { ...summary(), messageCount: 2 },
    messages: [
      {
        id: 'pi-1:m1',
        sessionId: 'pi-1',
        runId: 'pi-1:r1',
        role: 'user',
        text: 'run it',
        seq: 1,
        createdAt: '2026-11-13T00:00:00Z',
      },
      {
        id: 'pi-1:m2',
        sessionId: 'pi-1',
        runId: 'pi-1:r1',
        role: 'assistant',
        text: 'done',
        seq: 6,
        createdAt: '2026-11-13T00:00:01Z',
      },
    ],
    runs: [
      {
        id: 'pi-1:r1',
        sessionId: 'pi-1',
        status: 'completed',
        startedAt: '2026-11-13T00:00:00Z',
        endedAt: '2026-11-13T00:00:01Z',
        prompt: 'run it',
      },
    ],
  })
  const catalog = {
    agents: [
      {
        id: 'default',
        name: 'Default Agent',
        runtimeId: 'pi',
        modelId: 'auto/gpt-5.6-sol',
        isDefault: true,
        updatedAt: '2026-11-13T00:00:00Z',
      },
    ],
    runtimes: [
      {
        id: 'pi:1',
        runtimeId: 'pi',
        displayName: 'Pi Agent',
        version: '1.5.0',
        installPath: 'C:/pi.CMD',
        installSource: 'path',
        configPath: null,
        status: 'available',
        capabilities: {
          models: 'supported',
          customModels: 'supported',
          skills: 'supported',
          tools: 'supported',
          mcp: 'supported',
          sessions: 'supported',
        },
        health: { checkedAt: '2026-11-13T00:00:00Z', latencyMs: 5, detail: null },
        lastSeen: '2026-11-13T00:00:00Z',
        firstSeen: '2026-11-13T00:00:00Z',
        snapshotState: 'fresh',
        adapterRegistered: true,
      },
    ],
    models: [
      {
        runtimeId: 'pi',
        modelId: 'auto/gpt-5.6-sol',
        displayName: 'Gateway Sol',
        origin: 'custom',
        protocol: 'openai',
        endpoint: 'http://127.0.0.1:3425/v1',
        verified: true,
        verifiedAt: '2026-11-13T00:00:00Z',
        isDefault: true,
        enabled: true,
        updatedAt: '2026-11-13T00:00:00Z',
        hasCredential: true,
      },
    ],
    skills: [],
    tools: [],
    mcp: [],
    syncs: [],
    adapterFailures: [],
    scannedAt: '2026-11-13T00:00:00Z',
  }
  const internals = {
    invoke: async (command: string, args?: Record<string, unknown>) => {
      if (command === 'catalog_snapshot' || command === 'catalog_refresh') return catalog
      if (command === 'session_list') return { sessions: [], total: 0 }
      if (command === 'session_open') return summary()
      if (command === 'session_events') {
        // A poll that starts from the beginning gets the batch once; the ones
        // after it see nothing new, the way a finished turn behaves.
        const after = Number((args as { afterSeq?: number } | undefined)?.afterSeq ?? 0)
        return after > 0 ? [] : ledger
      }
      if (command === 'session_send') {
        await new Promise((resolve) => setTimeout(resolve, 200))
        return { runId: 'pi-1:r1', status: 'completed', eventCount: 5 }
      }
      if (command === 'session_detail') return detail()
      if (command === 'session_abort') return true
      return null
    },
  }
  ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ =
    internals as unknown as TauriInternals
}

describe('the keyboard when a running turn is replaced', () => {
  it('hands focus from the row the reader opened to the settled row', async () => {
    installSettlingHost()
    render(
      <MemoryRouter initialEntries={['/chat']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    const composer = screen.getByTestId('chat-composer')
    await waitFor(() => expect(composer).not.toBeDisabled(), { timeout: 5000 })
    await userEvent.type(composer, 'run it')
    await userEvent.click(screen.getByTestId('chat-send'))

    // While the turn runs: open the group of two calls and then one of them,
    // which leaves the keyboard inside the part of the page the settled turn
    // replaces. The step's own button survives its panel opening, so it is the
    // node a reader would really be sitting on.
    const group = await screen.findByTestId('chat-activity-group', undefined, { timeout: 5000 })
    await userEvent.click(head(group))
    const first = within(screen.getByTestId('chat-activity-group')).getAllByTestId('chat-live-tool')[0]
    await userEvent.click(head(first))
    expect(document.activeElement).toBe(head(first))
    const held = first.dataset.activityKey

    // Once the stored turn is on screen, focus is on the same call inside the
    // summary — not on the body, where it would restart the reader at the top
    // of the page. The group stays open because the reader opened it.
    const summary = await screen.findByTestId('chat-activity-summary', undefined, { timeout: 5000 })
    await waitFor(() => expect(document.activeElement).not.toBe(document.body), { timeout: 5000 })
    const settled = within(summary)
      .getAllByTestId('chat-activity-tool')
      .find((row) => row.dataset.activityKey === held) as HTMLElement
    expect(document.activeElement).toBe(head(settled))
    expect(head(settled)).toHaveAttribute('aria-expanded', 'true')
  })
})
