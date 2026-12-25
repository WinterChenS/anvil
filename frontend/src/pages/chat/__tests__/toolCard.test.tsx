import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { cleanup, render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { LanguageProvider } from '../../../i18n/LanguageProvider'
import type { LanguageEnvironment } from '../../../i18n/language'
import type { TurnPart } from '../../../chat/useChatSession'
import { TurnPartsList } from '../ChatPage'

afterEach(() => cleanup())

const environment: LanguageEnvironment = {
  initialLanguage: () => 'zh-CN',
  storage: { load: async () => undefined, save: async () => undefined },
  apply: () => undefined,
}
const wrap = (node: React.ReactNode) =>
  render(<LanguageProvider environment={environment}>{node}</LanguageProvider>)

const CHAT_CSS = readFileSync(resolve(process.cwd(), 'src/pages/chat/chat.css'), 'utf8')
function rule(selector: string): string {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
  const pattern = new RegExp(`${escaped}\\s*\\{([^}]*)\\}`)
  return pattern.exec(CHAT_CSS.replace(/\/\*[\s\S]*?\*\//g, ''))?.[1] ?? ''
}

const LONG_ARGS =
  'D:/project/anvil-wt/live-wt-01/frontend/src/pages/chat/ChatPage.tsx --mode=inspect --output=D:/anvil-temp/live/report.json --verbose'

function tool(
  overrides: Partial<{
    id: string
    name: string
    args: string
    ok: boolean | null
    output: string
    durationMs: number | null
  }> = {},
): TurnPart {
  return {
    kind: 'tool',
    key: `tool-${overrides.id ?? 'one'}`,
    tool: {
      id: overrides.id ?? 'one',
      name: overrides.name ?? 'read',
      args: overrides.args ?? LONG_ARGS,
      ok: overrides.ok === undefined ? true : overrides.ok,
      output: overrides.output ?? 'line one\nline two',
      ...(overrides.durationMs !== undefined ? { durationMs: overrides.durationMs } : {}),
    },
  }
}

describe('the live tool card', () => {
  it('keeps the runtime order and folds each card on its own', async () => {
    const parts: TurnPart[] = [
      { kind: 'text', key: 't1', text: '先看目录。' },
      tool({ id: 'a', name: 'ls', args: 'src', output: 'main.tsx' }),
      { kind: 'text', key: 't2', text: '再读文件。' },
      tool({ id: 'b', name: 'read', args: 'src/main.tsx', output: 'export default 1' }),
    ]
    wrap(<TurnPartsList parts={parts} />)
    const cards = screen.getAllByTestId('chat-live-tool')
    expect(cards.map((card) => card.dataset.status)).toEqual(['ok', 'ok'])
    expect(cards[0]).toHaveTextContent('ls')
    expect(cards[1]).toHaveTextContent('read')

    await userEvent.click(within(cards[0]).getByRole('button', { name: '展开或收起工具结果' }))
    expect(cards[0]).toHaveAttribute('aria-expanded', 'true')
    expect(cards[1]).toHaveAttribute('aria-expanded', 'false')
    // Images and the output sit in the card's own order: details below the row.
    expect(within(cards[0]).getByTestId('chat-tool-detail')).toHaveTextContent('main.tsx')
    expect(within(cards[1]).queryByTestId('chat-tool-detail')).toBeNull()
  })

  it('lays icon, name, target, state and caret on one grid row and ellipsizes the target', () => {
    wrap(<TurnPartsList parts={[tool()]} />)
    const row = screen.getByTestId('chat-live-tool').querySelector('.chat-tool-row')
    expect(row).not.toBeNull()
    const arg = within(screen.getByTestId('chat-live-tool')).getByText(LONG_ARGS)
    // One line in the row, the whole value on hover: a long path must not push
    // the caret or the state off the card.
    expect(arg).toHaveAttribute('title', LONG_ARGS)
    expect(arg.className).toContain('chat-tool-arg')

    const rowRule = rule('.chat-tool.is-live .chat-tool-row')
    expect(rowRule).toContain('display: grid')
    expect(rowRule).toMatch(
      /grid-template-columns:\s*20px minmax\(0, max-content\) minmax\(0, 1fr\) auto 14px/,
    )
    const argRule = rule('.chat-tool.is-live .chat-tool-arg')
    expect(argRule).toContain('min-width: 0')
    expect(rule('.chat-tool-arg')).toContain('white-space: nowrap')
    expect(rule('.chat-tool-arg')).toContain('text-overflow: ellipsis')
  })

  it('tells waiting, failed, unknown and done apart with elapsed time and an icon', async () => {
    wrap(
      <TurnPartsList
        live
        parts={[
          tool({ id: 'done', name: 'read', ok: true, durationMs: 487 }),
          tool({ id: 'running', name: 'bash', ok: null }),
          tool({ id: 'failed', name: 'grep', ok: false, durationMs: 20 }),
        ]}
      />,
    )
    // The two ordinary calls share one folded row. The failure does not join
    // it: its state is readable without opening anything, which is why it
    // stays a card of its own.
    const failedCard = screen.getByTestId('chat-live-tool')
    expect(failedCard.dataset.status).toBe('failed')
    const failedStatus = within(failedCard).getByTestId('chat-tool-status')
    expect(failedStatus).toHaveTextContent('20ms')
    expect(failedStatus.className).toContain('is-failed')
    expect(failedStatus.querySelector('[data-icon]')).toHaveAttribute('data-icon', 'xCircle')
    expect(failedStatus).not.toHaveTextContent('工具失败')

    // Inside the group each call keeps its own state, `data-status` included:
    // that attribute is what paints the row.
    await userEvent.click(within(screen.getByTestId('chat-activity-group')).getByRole('button'))
    const steps = within(screen.getByTestId('chat-activity-group')).getAllByTestId('chat-live-tool')
    expect(steps.map((step) => step.dataset.status)).toEqual(['ok', 'pending'])
    const doneStatus = within(steps[0]).getByTestId('chat-tool-status')
    expect(doneStatus).toHaveTextContent('487ms')
    expect(doneStatus.querySelector('[data-icon]')).toHaveAttribute('data-icon', 'check')
    expect(doneStatus).not.toHaveTextContent('完成')
    const pendingStatus = within(steps[1]).getByTestId('chat-tool-status')
    expect(pendingStatus).toHaveTextContent('')
    expect(pendingStatus.querySelector('[data-icon]')).toHaveAttribute('data-icon', 'clock')
    expect(pendingStatus).not.toHaveTextContent('执行中')

    cleanup()
    // The same missing result after the turn ended is not "running": the call
    // will never get a result, and saying so is the honest state.
    wrap(<TurnPartsList parts={[tool({ id: 'lost', ok: null })]} />)
    expect(screen.getByTestId('chat-live-tool').dataset.status).toBe('unknown')
    const unknownStatus = screen.getByTestId('chat-tool-status')
    expect(unknownStatus).toHaveTextContent('')
    expect(unknownStatus.querySelector('[data-icon]')).toHaveAttribute('data-icon', 'help')
    expect(unknownStatus.className).toContain('is-unknown')
    expect(unknownStatus).not.toHaveTextContent('结果未知')
  })

  it('keeps the complete output and copies it from the details', async () => {
    const output = '第一行\n第二行 with a very long path D:/project/anvil-wt/live-wt-01\n第三行'
    const writeText = vi.fn(async () => undefined)
    Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true })
    wrap(<TurnPartsList parts={[tool({ output })]} />)
    const card = screen.getByTestId('chat-live-tool')
    await userEvent.click(within(card).getByRole('button', { name: '展开或收起工具结果' }))
    const body = card.querySelector('.chat-tool-body')
    expect(body?.textContent).toBe(output)
    await userEvent.click(within(card).getByTestId('chat-tool-copy'))
    expect(writeText).toHaveBeenCalledWith(output)
  })

  it('still draws tool pictures while the text output is folded', () => {
    const png = 'aGVsbG8='
    const withImage: TurnPart = {
      kind: 'tool',
      key: 'tool-shot',
      tool: {
        id: 'shot',
        name: 'bash',
        args: 'screenshot',
        ok: true,
        output: 'saved',
        images: [{ data: png, mimeType: 'image/png' }],
      },
    }
    wrap(<TurnPartsList parts={[withImage]} />)
    const images = screen.getByTestId('chat-tool-images')
    expect(images.querySelector('img')).toHaveAttribute('src', `data:image/png;base64,${png}`)
    expect(screen.queryByTestId('chat-tool-detail')).toBeNull()
  })
})
