// The rows a turn's process is drawn in, and the sentence a folded row says.
//
// Two contracts are pinned here. First the copy: only numbers the runtime can
// vouch for — calls, categories, states and elapsed time — never a token count
// or a diff, in both languages. Second the disclosure: a collapsed row keeps no
// body in the DOM at all, so a copy control inside an invisible panel cannot be
// reached with Tab.

import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { useState } from 'react'
import { cleanup, render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, describe, expect, it } from 'vitest'
import { translate, type Language, type MessageKey } from '../../../i18n/catalogue'
import type { ActivityCounts, ToolStatus } from '../turnActivity'
// The component module is `ActivityRows`: a name that differs from the
// projection module `turnActivity.ts` only by case would resolve to it on this
// case-insensitive filesystem.
import {
  ActivityPanel,
  ActivityRow,
  ActivityStep,
  ActivitySteps,
  activityIcon,
  describeActivity,
  stepAction,
} from '../ActivityRows'

afterEach(() => cleanup())

const t = (language: Language) => (key: MessageKey, params?: Record<string, string | number>) =>
  translate(language, key, params)

type Phase = 'live' | 'completed' | 'aborted' | 'failed'

function counts(overrides: Partial<ActivityCounts> = {}): ActivityCounts {
  return {
    thinking: 0,
    tools: 0,
    ok: 0,
    failed: 0,
    pending: 0,
    unknown: 0,
    command: 0,
    read: 0,
    search: 0,
    edit: 0,
    other: 0,
    ...overrides,
  }
}

function say(activity: ActivityCounts, phase: Phase, language: Language): string {
  return describeActivity(activity, phase, t(language), language)
}

describe('the sentence a folded row says', () => {
  it('names reasoning only, and says it is still running while it is', () => {
    const thinking = counts({ thinking: 1 })
    expect(say(thinking, 'completed', 'zh-CN')).toBe('思考过程')
    expect(say(thinking, 'live', 'zh-CN')).toBe('正在思考')
    expect(say(thinking, 'completed', 'en-US')).toBe('Thought process')
    expect(say(thinking, 'live', 'en-US')).toBe('Thinking now')
  })

  it('counts finished commands in the past tense', () => {
    const done = counts({ tools: 3, ok: 3, command: 3 })
    expect(say(done, 'completed', 'zh-CN')).toBe('执行了 3 条命令')
    expect(say(done, 'completed', 'en-US')).toBe('Ran 3 commands')
  })

  it('splits a running group into what landed and what is still moving', () => {
    const running = counts({ tools: 3, ok: 2, pending: 1, command: 3 })
    expect(say(running, 'live', 'zh-CN')).toBe('已完成 2 条命令 · 1 条执行中')
    expect(say(running, 'live', 'en-US')).toBe('2 commands done · 1 running')
  })

  it('does not claim a finished count for a call that has not returned', () => {
    // One command, no result yet: "0 done · 1 running" would be arithmetic, not
    // a sentence anyone wants to read.
    const waiting = counts({ tools: 1, pending: 1, command: 1 })
    expect(say(waiting, 'live', 'zh-CN')).toBe('正在执行命令')
    expect(say(waiting, 'live', 'en-US')).toBe('Running a command')
  })

  it('counts read calls, not the files they touched', () => {
    // Reading the same path twice is two calls; the row must not report one
    // file, and must not report two files either.
    const twice = counts({ tools: 2, ok: 2, read: 2 })
    expect(say(twice, 'completed', 'zh-CN')).toBe('读取文件 2 次')
    expect(say(twice, 'completed', 'en-US')).toBe('Read 2 files')
    expect(say(counts({ tools: 1, ok: 1, read: 1 }), 'completed', 'en-US')).toBe('Read 1 file')
    expect(say(counts({ tools: 1, ok: 1, read: 1 }), 'completed', 'zh-CN')).toBe('读取文件 1 次')
  })

  it('lists two categories in one phrase, in a stable order', () => {
    const mixed = counts({ tools: 5, ok: 5, read: 2, command: 3 })
    expect(say(mixed, 'completed', 'zh-CN')).toBe('读取文件 2 次，执行了 3 条命令')
    expect(say(mixed, 'completed', 'en-US')).toBe('Read 2 files, ran 3 commands')
  })

  it('keeps two primary actions and folds the rest into one count', () => {
    const three = counts({ tools: 6, ok: 6, read: 2, command: 3, other: 1 })
    expect(say(three, 'completed', 'zh-CN')).toBe('读取文件 2 次，执行了 3 条命令，其他 1 次')
    expect(say(three, 'completed', 'en-US')).toBe('Read 2 files, ran 3 commands, 1 other')

    const four = counts({ tools: 7, ok: 7, read: 2, command: 3, search: 1, edit: 1 })
    expect(say(four, 'completed', 'zh-CN')).toBe('读取文件 2 次，执行了 3 条命令，其他 2 次')
  })

  it('falls back to plain tool calls when nothing is a known category', () => {
    const unknownTools = counts({ tools: 4, ok: 4, other: 4 })
    expect(say(unknownTools, 'completed', 'zh-CN')).toBe('调用工具 4 次')
    expect(say(unknownTools, 'completed', 'en-US')).toBe('4 tool calls')
  })

  it('never reads as all-clear when one call failed', () => {
    const mixed = counts({ tools: 3, ok: 2, failed: 1, command: 3 })
    const zh = say(mixed, 'completed', 'zh-CN')
    expect(zh).toBe('执行了 3 条命令 · 其中 1 条失败')
    expect(zh).toContain('3 条命令')
    const en = say(mixed, 'completed', 'en-US')
    expect(en).toBe('Ran 3 commands · 1 failed')
  })

  it('names the failed count even when nothing succeeded', () => {
    expect(say(counts({ tools: 1, failed: 1, command: 1 }), 'completed', 'zh-CN')).toBe(
      '执行了 1 条命令 · 其中 1 条失败',
    )
    // A call that ended without a result is not a success either.
    expect(say(counts({ tools: 1, unknown: 1, read: 1 }), 'completed', 'zh-CN')).toBe('读取 1 次')
  })

  it('describes a tool that ran next to reasoning by the tool, not by the thinking', () => {
    const one = counts({ thinking: 1, tools: 1, ok: 1, command: 1 })
    expect(say(one, 'completed', 'zh-CN')).toBe('执行了 1 条命令')
    expect(say(one, 'completed', 'en-US')).toBe('Ran 1 command')
  })

  it('says nothing at all when the node has nothing to count', () => {
    expect(say(counts(), 'completed', 'zh-CN')).toBe('')
  })
})

describe('the icon of a folded row', () => {
  it('is a file for reads, a sparkle for reasoning and a terminal for the rest', () => {
    expect(activityIcon(counts({ thinking: 2 }))).toBe('sparkle')
    expect(activityIcon(counts({ tools: 2, ok: 2, read: 2 }))).toBe('file')
    expect(activityIcon(counts({ tools: 2, ok: 2, read: 1, command: 1 }))).toBe('terminal')
    expect(activityIcon(counts({ tools: 1, ok: 1, other: 1 }))).toBe('terminal')
  })
})

describe('the verb of a step', () => {
  it('uses the catalogue for every category', () => {
    const zh = t('zh-CN')
    const en = t('en-US')
    expect(stepAction('command', zh)).toBe('运行')
    expect(stepAction('read', zh)).toBe('读取')
    expect(stepAction('search', zh)).toBe('搜索')
    expect(stepAction('edit', zh)).toBe('编辑')
    expect(stepAction('other', zh)).toBe('工具')
    expect(stepAction('command', en)).toBe('Run')
    expect(stepAction('read', en)).toBe('Read')
    expect(stepAction('other', en)).toBe('Tool')
  })
})

function RowHarness({ expandable = true }: { expandable?: boolean }) {
  const [open, setOpen] = useState(false)
  return (
    <ActivityRow
      icon="terminal"
      label="执行了 3 条命令"
      note="1:08"
      live
      open={open}
      expandable={expandable}
      onToggle={() => setOpen(!open)}
      testId="row"
    >
      <p>读取 mt06-package.md</p>
    </ActivityRow>
  )
}

describe('ActivityRow', () => {
  it('keeps no panel in the document while it is collapsed', () => {
    render(<RowHarness />)
    const button = screen.getByRole('button', { name: /执行了 3 条命令/ })
    expect(button).toHaveAttribute('aria-expanded', 'false')
    expect(button.getAttribute('aria-controls')).toBeTruthy()
    // The id it points at must not exist yet: a hidden body would still hold a
    // copy button in the Tab order.
    expect(document.getElementById(button.getAttribute('aria-controls') ?? '')).toBeNull()
    expect(screen.queryByText('读取 mt06-package.md')).toBeNull()
    expect(screen.getByTestId('row')).toHaveTextContent('1:08')
  })

  it('opens on click, and the panel is the one aria-controls names', async () => {
    render(<RowHarness />)
    const button = screen.getByRole('button', { name: /执行了 3 条命令/ })
    await userEvent.click(button)
    expect(button).toHaveAttribute('aria-expanded', 'true')
    const panel = document.getElementById(button.getAttribute('aria-controls') ?? '')
    expect(panel).not.toBeNull()
    expect(panel).toHaveAttribute('role', 'group')
    expect(panel).toHaveTextContent('读取 mt06-package.md')
  })

  it('closes again on Enter and on Space', async () => {
    render(<RowHarness />)
    const button = screen.getByRole('button', { name: /执行了 3 条命令/ })
    await userEvent.click(button)
    expect(button).toHaveAttribute('aria-expanded', 'true')
    await userEvent.keyboard('{Enter}')
    expect(button).toHaveAttribute('aria-expanded', 'false')
    await userEvent.keyboard(' ')
    expect(button).toHaveAttribute('aria-expanded', 'true')
  })

  it('offers no arrow and no control when it is only information', () => {
    render(<RowHarness expandable={false} />)
    const row = screen.getByTestId('row')
    expect(within(row).queryByRole('button')).toBeNull()
    expect(row.querySelector('.chat-activity-caret')).toBeNull()
  })
})

function PanelHarness() {
  const [open, setOpen] = useState(true)
  return (
    <ActivityPanel
      icon="terminal"
      label="执行了 3 条命令"
      open={open}
      onToggle={() => setOpen(!open)}
      testId="panel"
    >
      <ActivitySteps>
        <ActivityStep
          icon="file"
          action="读取"
          target="mt06-package.md"
          status="ok"
          durationMs={487}
          open={false}
          onToggle={() => {}}
          testId="step"
        />
      </ActivitySteps>
    </ActivityPanel>
  )
}

describe('ActivityPanel', () => {
  it('draws its children while open, under the id its head controls', () => {
    render(<PanelHarness />)
    const head = screen.getByRole('button', { name: '执行了 3 条命令' })
    expect(head).toHaveAttribute('aria-expanded', 'true')
    const body = document.getElementById(head.getAttribute('aria-controls') ?? '')
    expect(body).not.toBeNull()
    expect(body).toHaveAttribute('role', 'group')
    expect(within(body as HTMLElement).getByText('mt06-package.md')).toBeTruthy()
  })

  it('removes the children from the DOM when it closes', async () => {
    render(<PanelHarness />)
    const head = screen.getByRole('button', { name: '执行了 3 条命令' })
    await userEvent.click(head)
    expect(head).toHaveAttribute('aria-expanded', 'false')
    expect(document.getElementById(head.getAttribute('aria-controls') ?? '')).toBeNull()
    expect(screen.queryByText('mt06-package.md')).toBeNull()
  })
})

function StepHarness({ status, expandable = true }: { status: ToolStatus; expandable?: boolean }) {
  const [open, setOpen] = useState(false)
  return (
    <ActivitySteps>
      <ActivityStep
        icon="terminal"
        action="运行"
        target="cargo test"
        status={status}
        durationMs={487}
        open={open}
        expandable={expandable}
        onToggle={() => setOpen(!open)}
        testId="step"
      >
        <pre>cargo test --locked</pre>
      </ActivityStep>
    </ActivitySteps>
  )
}

describe('ActivityStep', () => {
  it('exposes all four states on the row with their icons', () => {
    const states: ToolStatus[] = ['ok', 'failed', 'pending', 'unknown']
    const icons: Record<ToolStatus, string> = {
      ok: 'check',
      failed: 'xCircle',
      pending: 'clock',
      unknown: 'help',
    }
    render(
      <ActivitySteps>
        {states.map((status) => (
          <ActivityStep
            key={status}
            icon="terminal"
            action="运行"
            status={status}
            durationMs={status === 'ok' ? 487 : status === 'failed' ? 20 : undefined}
            open={false}
            onToggle={() => {}}
            testId={`step-${status}`}
          />
        ))}
      </ActivitySteps>,
    )
    expect(screen.getAllByRole('listitem').map((item) => item.dataset.status)).toEqual(states)
    for (const status of states) {
      const row = screen.getByTestId(`step-${status}`)
      const badge = within(row).getByTestId('chat-tool-status')
      expect(badge.querySelector('[data-icon]')).toHaveAttribute('data-icon', icons[status])
      expect(badge).not.toHaveTextContent(/完成|工具失败|执行中|结果未知/)
    }
    expect(within(screen.getByTestId('step-ok')).getByTestId('chat-tool-status')).toHaveTextContent('487ms')
    expect(within(screen.getByTestId('step-failed')).getByTestId('chat-tool-status')).toHaveTextContent('20ms')
    expect(within(screen.getByTestId('step-pending')).getByTestId('chat-tool-status')).toHaveTextContent('')
    expect(within(screen.getByTestId('step-unknown')).getByTestId('chat-tool-status')).toHaveTextContent('')
  })

  it('shows the second layer only after the call is opened', async () => {
    render(<StepHarness status="ok" />)
    const button = screen.getByRole('button', { name: /cargo test/ })
    expect(screen.queryByText('cargo test --locked')).toBeNull()
    await userEvent.click(button)
    expect(button).toHaveAttribute('aria-expanded', 'true')
    expect(screen.getByText('cargo test --locked')).toBeTruthy()
    await userEvent.click(button)
    expect(screen.queryByText('cargo test --locked')).toBeNull()
  })

  it('drops the arrow for a call with no detail behind it', () => {
    render(<StepHarness status="ok" expandable={false} />)
    const step = screen.getByTestId('step')
    expect(within(step).queryByRole('button')).toBeNull()
    expect(step.querySelector('.chat-activity-caret')).toBeNull()
  })
})

describe('what the rows may never say', () => {
  it('allows elapsed time but keeps tokens and diffs out of the rendered transcript', () => {
    render(
      <ActivityPanel icon="terminal" label="读取文件 2 次，执行了 3 条命令" open onToggle={() => {}}>
        <ActivitySteps>
          <ActivityStep
            icon="terminal"
            action="运行"
            target="cargo build"
            status="ok"
            durationMs={487}
            open
            onToggle={() => {}}
          >
            <span>compiling</span>
          </ActivityStep>
        </ActivitySteps>
      </ActivityPanel>,
    )
    const text = document.body.textContent ?? ''
    expect(text).toContain('487ms')
    expect(text).not.toMatch(/token/i)
    expect(text).not.toMatch(/[+−-]\s?\d/)
    expect(text).not.toMatch(/完成|工具失败|执行中|结果未知/)
  })
})

const CHAT_CSS = readFileSync(resolve(process.cwd(), 'src/pages/chat/chat.css'), 'utf8')

// Only the block this task appended, so an earlier rule with the same shape
// cannot make an assertion pass by accident.
const ACTIVITY_CSS = CHAT_CSS.slice(CHAT_CSS.indexOf('Turn activity: one compact row'))

type CssRule = { selectors: string[]; body: string }

/** Top-level rules only; at-rule blocks are skipped as a whole. */
function topLevelRules(css: string): CssRule[] {
  const body = css.replace(/\/\*[\s\S]*?\*\//g, '')
  const rules: CssRule[] = []
  let index = 0
  while (index < body.length) {
    const open = body.indexOf('{', index)
    if (open === -1) break
    const prelude = body.slice(index, open).trim()
    if (prelude.startsWith('@')) {
      let depth = 1
      let cursor = open + 1
      while (cursor < body.length && depth > 0) {
        if (body[cursor] === '{') depth += 1
        else if (body[cursor] === '}') depth -= 1
        cursor += 1
      }
      index = cursor
      continue
    }
    const close = body.indexOf('}', open)
    if (close === -1) break
    rules.push({
      selectors: prelude.split(',').map((selector) => selector.trim().replace(/\s+/g, ' ')),
      body: body.slice(open + 1, close),
    })
    index = close + 1
  }
  return rules
}

const RULES = topLevelRules(ACTIVITY_CSS)
// The whole sheet, for the declarations the detail gets from the tool card it
// reuses rather than from this block.
const ALL_RULES = topLevelRules(CHAT_CSS)

/** Every declaration that would apply to one selector, in source order. */
function rule(selector: string): string {
  return RULES.filter((entry) => entry.selectors.includes(selector))
    .map((entry) => entry.body)
    .join('\n')
}

/** The same lookup over the whole stylesheet. */
function fullRule(selector: string): string {
  return ALL_RULES.filter((entry) => entry.selectors.includes(selector))
    .map((entry) => entry.body)
    .join('\n')
}

describe('the activity stylesheet', () => {
  it('paints the four states with the tokens the tool cards use', () => {
    const tone: Record<ToolStatus, string> = {
      ok: 'var(--success)',
      failed: 'var(--danger)',
      pending: 'var(--warn)',
      unknown: 'var(--muted)',
    }
    for (const [status, token] of Object.entries(tone)) {
      const body = rule(`.chat-activity-step[data-status='${status}'] .chat-activity-step-status`)
      expect(body, status).toContain(`color: ${token}`)
    }
  })

  it('keeps a collapsed row flat and an open group inside the measured sizes', () => {
    const head = rule('.chat-activity-row-head')
    expect(head).toContain('min-height: 32px')
    expect(head).toContain('border: 0')
    expect(head).toContain('background: transparent')
    expect(head).toContain('font-size: var(--text-md)')
    expect(head).toContain('line-height: 20px')

    const panel = rule('.chat-activity-panel')
    expect(panel).toContain('border: 1px solid var(--border)')
    expect(panel).toContain('border-radius: var(--r-lg)')

    const panelHead = rule('.chat-activity-panel-head')
    expect(panelHead).toContain('height: 35px')
    expect(panelHead).toContain('padding: 0 var(--space-6)')
  })

  it('gives the detail its own surface and its own scroll', () => {
    // The detail of a step is the tool detail itself, so the block supplies the
    // scroll and the tool card supplies the surface and the monospace text.
    const body = rule('.chat-activity-step-body .chat-tool-body')
    expect(body).toContain('max-height: min(40vh, 360px)')
    expect(body).toContain('overflow: auto')
    expect(fullRule('.chat-tool-body')).toContain('font-family: var(--font-mono)')
    expect(fullRule('.chat-tool-detail')).toContain('background: var(--surface-2)')
  })

  it('draws the copy control of an opened step without a hover', () => {
    // Left to the shared hover rule it is never seen: an opened step is already
    // two clicks deep, and this is the only control in the detail's head.
    const copy = rule('.chat-activity-step-body .chat-copy-btn')
    expect(copy).toContain('opacity: 1')
    expect(copy).toContain('pointer-events: auto')
  })

  it('adds an outline on focus and no shape', () => {
    for (const selector of [
      'button.chat-activity-row-head:focus-visible',
      'button.chat-activity-panel-head:focus-visible',
      'button.chat-activity-step-row:focus-visible',
    ]) {
      const body = rule(selector)
      expect(body, selector).toContain('outline: 2px solid var(--accent)')
      expect(body, selector).not.toContain('border-radius')
    }
  })

  it('turns motion off when the reader asked for less', () => {
    const reduced = ACTIVITY_CSS.slice(
      ACTIVITY_CSS.indexOf('@media (prefers-reduced-motion: reduce)'),
    )
    expect(reduced).toContain('.chat-activity-caret')
    expect(reduced).toContain('.chat-activity-panel-body')
    expect(reduced).toContain('animation: none')
    expect(reduced).toContain('transition: none')
  })
})
