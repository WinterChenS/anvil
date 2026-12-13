import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { cleanup, render, screen, within } from '@testing-library/react'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { AppRoutes } from '../../../App'
import type { TauriInternals } from '../../../host/tauri'

const LONG_NAME = 'handoff-report-generator-for-weekly-oncall-rotation'

const snapshot = {
  runtimes: [
    {
      id: 'pi:1',
      runtimeId: 'pi',
      displayName: 'Pi Agent',
      version: '1.5.0',
      installPath: 'C:/bin/pi.cmd',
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
      health: { checkedAt: '2026-11-21T00:00:00Z', latencyMs: 1, detail: null },
      lastSeen: '2026-11-21T00:00:00Z',
      firstSeen: '2026-11-21T00:00:00Z',
      snapshotState: 'fresh',
      adapterRegistered: true,
    },
  ],
  models: [],
  agents: [],
  skills: [
    {
      runtimeId: 'pi',
      name: LONG_NAME,
      description: '按值班轮次整理告警、处理动作与遗留问题',
      root: 'D:/anvil/skills',
      path: 'D:/anvil/skills/handoff-report-generator-for-weekly-oncall-rotation/SKILL.md',
      state: 'valid',
      reason: null,
      updatedAt: '2026-11-21T00:00:00Z',
    },
    {
      runtimeId: 'pi',
      name: 'legacy-audit',
      description: '',
      root: 'D:/anvil/skills',
      path: 'D:/anvil/skills/legacy-audit/SKILL.md',
      state: 'invalid',
      reason: 'front matter 缺少 name 字段',
      updatedAt: '2026-11-20T00:00:00Z',
    },
  ],
  tools: [],
  mcp: [],
  syncs: [],
  adapterFailures: [],
  scannedAt: '2026-11-21T00:00:00Z',
}

function installHost() {
  const internals = {
    invoke: async (command: string) => {
      if (command === 'catalog_snapshot' || command === 'catalog_sync_inventory') return snapshot
      if (command === 'session_list') return { sessions: [], total: 0 }
      if (command === 'session_projects') return []
      return null
    },
  }
  ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ =
    internals as unknown as TauriInternals
}

beforeEach(() => {
  window.localStorage.clear()
  document.documentElement.lang = 'zh-CN'
})

afterEach(() => {
  cleanup()
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
})

describe('skills live rows', () => {
  it('keeps a long name on one line and still exposes the whole value', async () => {
    installHost()
    render(
      <MemoryRouter initialEntries={['/skills']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    const grid = await screen.findByTestId('skills-grid')
    const card = within(grid).getByText(LONG_NAME)
    // Truncation is a CSS contract; the value behind it is the title.
    expect(card).toHaveAttribute('title', LONG_NAME)
    expect(card).toHaveClass('skills-card-name')
    expect(card.parentElement).toHaveClass('skills-card-head-copy')
    const path = within(grid).getAllByTitle(/D:\/anvil\/skills\/[^/]+\/SKILL\.md/)[0]
    expect(path).toHaveClass('skills-card-path')
  })

  it('shows the runtime and the real state once, plus the reason when invalid', async () => {
    installHost()
    render(
      <MemoryRouter initialEntries={['/skills']}>
        <AppRoutes />
      </MemoryRouter>,
    )
    await screen.findByTestId('skills-grid')
    const pages = screen.getAllByTestId('skill-item')
    const valid = pages.find((node) => node.getAttribute('data-skill') === LONG_NAME) as HTMLElement
    const invalid = pages.find((node) => node.getAttribute('data-skill') === 'legacy-audit') as HTMLElement

    expect(within(valid).getByText('pi · valid')).toBeInTheDocument()
    // The state used to appear twice: in the meta line and again as a chip.
    expect(valid.querySelector('.skills-chip')).toBeNull()
    expect(valid.textContent?.match(/valid/g)).toHaveLength(1)
    expect(invalid.querySelector('.skills-chip')).toBeNull()
    expect(invalid.textContent?.match(/invalid/g)).toHaveLength(1)
    expect(within(invalid).getByText('front matter 缺少 name 字段')).toHaveClass('skills-card-reason')

    // Live stays live: no prototype banner, and the sample-only filters keep
    // their original condition instead of pretending to filter real rows.
    expect(screen.getByTestId('skills-page')).toHaveAttribute('data-sample', 'false')
    expect(screen.queryByTestId('sample-banner')).toBeNull()
    expect(screen.getByLabelText('全部来源')).toBeDisabled()
    expect(screen.getByLabelText('全部 Bot')).toBeDisabled()
  })
})

describe('skills truncation contract', () => {
  it('ellipsizes the name and the on-disk path at the tail', () => {
    const css = readFileSync(resolve(process.cwd(), 'src/pages/skills/skills.css'), 'utf8')
    const name = css.slice(css.indexOf('.skills-card-name {'))
    const nameBlock = name.slice(0, name.indexOf('}'))
    expect(nameBlock).toContain('text-overflow: ellipsis')
    expect(nameBlock).toContain('white-space: nowrap')
    const path = css.slice(css.indexOf('.skills-card-path {'))
    const pathBlock = path.slice(0, path.indexOf('}'))
    expect(pathBlock).toContain('text-overflow: ellipsis')
    expect(pathBlock).toContain('min-width: 0')
  })
})
