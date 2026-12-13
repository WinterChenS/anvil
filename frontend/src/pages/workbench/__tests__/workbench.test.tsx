import { cleanup, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { AppRoutes } from '../../../App'

function renderAt(url: string) {
  return render(
    <MemoryRouter initialEntries={[url]}>
      <AppRoutes />
    </MemoryRouter>,
  )
}

beforeEach(() => {
  window.localStorage.clear()
  document.documentElement.lang = 'zh-CN'
  document.title = ''
})

afterEach(cleanup)

/** The one block the first screen offers; W1's four states all render it. */
function nextBlock() {
  return within(screen.getByTestId('workbench-page')).getByTestId('workbench-next')
}

describe('workbench normal entry', () => {
  it('opens on the work block, not on statistics', async () => {
    renderAt('/')
    const page = screen.getByTestId('workbench-page')
    expect(screen.getByRole('heading', { level: 1 })).toBeInTheDocument()
    // Without a desktop host nothing can be checked, and the page says so where
    // the first action is — not in a card at the bottom of a long scroll.
    expect(page.getAttribute('data-workbench-state')).toBe('failed')
    expect(within(nextBlock()).getByTestId('workbench-recheck')).toHaveTextContent('重新检查')
    expect(within(page).getByTestId('workbench-failed')).toHaveTextContent('没有连上桌面宿主')
    // Statistics and the year heatmap are closed, so the page holds no numbers
    // and no tab stops inside the activity block.
    expect(within(page).queryByTestId('workbench-activity-panel')).toBeNull()
    expect(document.querySelector('[data-stat]')).toBeNull()
    expect(screen.queryByRole('gridcell')).toBeNull()
    expect(screen.queryByTestId('sample-banner')).toBeNull()
    expect(screen.queryByTestId('nav-count-chat')).toBeNull()
  })

  it('does not show prototype fixtures in the normal entry', () => {
    renderAt('/')
    for (const fixture of ['34', '1,284', '6.2M', '298', '1,489', '陈羽', '迁移工程师', 'v1-to-v2-migration-plan.md']) {
      expect(screen.queryByText(fixture), `fixture ${fixture}`).toBeNull()
    }
  })

  it('offers only actions it can carry out', async () => {
    const user = userEvent.setup()
    renderAt('/')
    const page = screen.getByTestId('workbench-page')
    // The retry, and the disclosure. No "all chats", no "manage": those would
    // be dead controls on an entry that has read nothing.
    expect(within(page).getAllByRole('button').map((button) => button.textContent?.trim())).toEqual([
      '重新检查',
      '查看活跃度',
    ])
    await user.click(within(page).getByTestId('workbench-recheck'))
    await waitFor(() => expect(screen.getByTestId('workbench-next')).toHaveAttribute('data-state', 'failed'))
    expect(screen.queryByText(/样例模式/)).toBeNull()
  })

  it('keeps the activity numbers one keystroke away', async () => {
    const user = userEvent.setup()
    renderAt('/')
    const page = screen.getByTestId('workbench-page')
    const toggle = within(page).getByTestId('workbench-activity-toggle')
    expect(toggle).toHaveAttribute('aria-expanded', 'false')
    await user.click(toggle)
    expect(toggle).toHaveAttribute('aria-expanded', 'true')
    // Read failed, so every cell says so instead of printing a convincing zero.
    for (const key of ['sessions', 'toolCalls', 'tokens', 'pending']) {
      expect(document.querySelector(`[data-stat="${key}"]`)).toHaveAttribute('data-state', 'failed')
    }
    expect(within(page).getByRole('heading', { name: 'Bot 工作活跃度' })).toBeInTheDocument()
  })
})

describe('workbench sample entry', () => {
  it('shows prototype data only through the isolated sample URL', async () => {
    const user = userEvent.setup()
    renderAt('/?sample=workbench')
    expect(screen.getByTestId('sample-banner')).toHaveTextContent('原型样例数据')
    // The banner shares the heading row, so the sample entry measures the same
    // first-screen layout as the product entry.
    expect(screen.getByTestId('sample-banner').closest('.wb-page-head')).not.toBeNull()
    expect(screen.getByTestId('nav-count-chat')).toHaveTextContent('4')
    expect(screen.getByText(/陈羽/)).toBeInTheDocument()
    // The sample opens on work it can continue, with the fixture bots named.
    const page = screen.getByTestId('workbench-page')
    expect(page.getAttribute('data-workbench-state')).toBe('readyHistory')
    expect(within(page).getByTestId('workbench-attention')).toHaveTextContent('API 迁移评估：v1 → v2 兼容性')
    expect(within(page).getByTestId('workbench-recent-chats')).toHaveTextContent('迁移工程师')
    expect(within(page).getByTestId('workbench-recent-artifacts')).toHaveTextContent('v1-to-v2-migration-plan.md')

    await user.click(within(page).getByTestId('workbench-activity-toggle'))
    expect(screen.getByText('34')).toBeInTheDocument()
    expect(screen.getByText('1,284')).toBeInTheDocument()
    expect(screen.getByText('6.2M')).toBeInTheDocument()
    expect(screen.getByText('1,489')).toBeInTheDocument()
    expect(screen.getByText('依赖漏洞扫描')).toBeInTheDocument()
  })

  it('also reaches the sample through the isolated path alias', async () => {
    const user = userEvent.setup()
    renderAt('/__sample/workbench')
    expect(screen.getByTestId('sample-banner')).toBeInTheDocument()
    await user.click(screen.getByTestId('workbench-activity-toggle'))
    expect(screen.getByText('34')).toBeInTheDocument()
  })

  it('never fakes success for sample actions', async () => {
    const user = userEvent.setup()
    renderAt('/?sample=workbench')
    const page = screen.getByTestId('workbench-page')
    const newChat = within(page).getByTestId('workbench-new-chat')
    expect(newChat).not.toBeDisabled()
    await user.click(newChat)
    expect(screen.getByTestId('workbench-notice')).toHaveTextContent('样例模式：业务操作未接入')
  })
})

describe('quick jump palette', () => {
  it('opens a flat 14-item listbox with the prototype sub labels', async () => {
    const user = userEvent.setup()
    renderAt('/')
    const trigger = screen.getByRole('button', { name: '搜索' })
    await user.click(trigger)
    const dialog = screen.getByRole('dialog', { name: '快速跳转' })
    expect(dialog).toHaveAttribute('aria-modal', 'true')
    const list = within(dialog).getByRole('listbox', { name: '快速跳转' })
    const options = within(list).getAllByRole('option')
    expect(options).toHaveLength(14)
    expect(options[0]).toHaveAccessibleName(/工作台.*页面/)
    expect(options[0]).toHaveAttribute('aria-selected', 'true')
    expect(options[7]).toHaveAccessibleName(/定时任务.*自动化/)
    expect(options[9]).toHaveAccessibleName(/新建对话.*操作 · 对话/)
    expect(options[10]).toHaveAccessibleName(/新建定时任务.*操作 · 自动化/)
    expect(options[11]).toHaveAccessibleName(/添加 MCP 服务.*操作 · MCP/)
    expect(options[12]).toHaveAccessibleName(/管理本地运行时.*设置/)
    expect(options[13]).toHaveAccessibleName(/Token 用量审计.*设置/)
    expect(within(dialog).getByText('移动')).toBeInTheDocument()
    expect(within(dialog).getByText('打开')).toBeInTheDocument()
    expect(within(dialog).getByText('呼出')).toBeInTheDocument()
    expect(within(dialog).getByText('ESC')).toBeInTheDocument()
  })

  it('moves with arrows, opens with Enter, closes with Escape and returns focus', async () => {
    const user = userEvent.setup()
    renderAt('/')
    const trigger = screen.getByRole('button', { name: '搜索' })
    await user.click(trigger)
    const dialog = screen.getByRole('dialog', { name: '快速跳转' })
    const input = within(dialog).getByRole('combobox')
    await waitFor(() => expect(document.activeElement).toBe(input))
    await user.keyboard('{ArrowDown}')
    expect(within(dialog).getAllByRole('option')[1]).toHaveAttribute('aria-selected', 'true')
    await user.keyboard('{ArrowUp}')
    expect(within(dialog).getAllByRole('option')[0]).toHaveAttribute('aria-selected', 'true')
    await user.keyboard('{ArrowDown}')
    await user.keyboard('{ArrowDown}')
    expect(within(dialog).getAllByRole('option')[2]).toHaveAttribute('aria-selected', 'true')
    await user.keyboard('{Enter}')
    await waitFor(() => expect(screen.queryByRole('dialog', { name: '快速跳转' })).toBeNull())
    await waitFor(() => expect(screen.getByTestId('agents-page')).toBeInTheDocument())
    await waitFor(() => expect(document.activeElement).toBe(trigger))
  })

  it('closes with Escape and returns focus to the toolbar trigger', async () => {
    const user = userEvent.setup()
    renderAt('/')
    const trigger = screen.getByRole('button', { name: '搜索' })
    await user.click(trigger)
    await waitFor(() => expect(screen.getByRole('dialog', { name: '快速跳转' })).toBeInTheDocument())
    await user.keyboard('{Escape}')
    await waitFor(() => expect(screen.queryByRole('dialog', { name: '快速跳转' })).toBeNull())
    await waitFor(() => expect(document.activeElement).toBe(trigger))
  })

  it('shows the empty result and opens the real screen behind each action', async () => {
    const user = userEvent.setup()
    renderAt('/')
    const trigger = screen.getByRole('button', { name: '搜索' })
    await user.click(trigger)
    const dialog = screen.getByRole('dialog', { name: '快速跳转' })
    const input = within(dialog).getByRole('combobox')
    await user.type(input, '不存在的关键词')
    expect(within(dialog).getByText('没有匹配的页面或操作')).toBeInTheDocument()
    await user.clear(input)
    // The Token usage audit shortcut now lands on the observability section,
    // not on a "coming later" notice.
    const action = within(dialog).getByRole('option', { name: /Token 用量审计/ })
    await user.click(action)
    await waitFor(() => expect(screen.queryByRole('dialog', { name: '快速跳转' })).toBeNull())
    expect(screen.getByTestId('settings-page')).toBeInTheDocument()
  })

  it('starts a fresh chat by clearing the active conversation', async () => {
    const user = userEvent.setup()
    window.localStorage.setItem('anvil.chat.session', 'old-session')
    renderAt('/')
    await user.click(screen.getByRole('button', { name: '搜索' }))
    const dialog = screen.getByRole('dialog', { name: '快速跳转' })
    await user.click(within(dialog).getByRole('option', { name: /新建对话/ }))
    await waitFor(() => expect(screen.queryByRole('dialog', { name: '快速跳转' })).toBeNull())
    expect(window.localStorage.getItem('anvil.chat.session')).toBeNull()
  })

  it('keeps focus in the palette input on Tab', async () => {
    const user = userEvent.setup()
    renderAt('/')
    await user.click(screen.getByRole('button', { name: '搜索' }))
    const dialog = screen.getByRole('dialog', { name: '快速跳转' })
    const input = within(dialog).getByRole('combobox')
    await waitFor(() => expect(document.activeElement).toBe(input))
    await user.tab()
    expect(document.activeElement).toBe(input)
  })
})

describe('workbench i18n', () => {
  it('renders English normal state without Chinese residue', async () => {
    window.localStorage.setItem('anvil.language', 'en-US')
    renderAt('/')
    await waitFor(() => expect(screen.getByRole('button', { name: 'View activity' })).toBeInTheDocument())
    // No host: C1's "the check did not finish" is what a window can say.
    expect(
      within(screen.getByTestId('workbench-next')).getByRole('heading', { name: 'The runtime check did not finish' }),
    ).toBeInTheDocument()
    expect(screen.getByTestId('workbench-recheck')).toHaveTextContent('Check again')
    await waitFor(() => expect(document.documentElement.lang).toBe('en-US'))
    expect(document.body.textContent).not.toMatch(/[\u4e00-\u9fff]/)
  })
})
