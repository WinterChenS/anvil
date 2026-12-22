import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { cleanup, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { AppRoutes } from '../../../App'
import type { TauriInternals } from '../../../host/tauri'
import type { LibraryView } from '../client'

const IMPORTED_PATH =
  'D:\\anvil\\library\\2026\\11\\quarterly-retention-review-plan-with-a-very-long-name.md'
const USED_PATH = 'D:/proj/out/report.md'

const view: LibraryView = {
  assets: [
    {
      id: 'lib-1',
      name: 'quarterly-retention-review-plan-with-a-very-long-name.md',
      path: IMPORTED_PATH,
      relative: 'library/quarterly-retention-review-plan-with-a-very-long-name.md',
      ext: 'md',
      kind: 'doc',
      bytes: 18_432,
      session: '',
      sessionId: '',
      at: '2026-11-21T10:05:00Z',
      source: 'library',
    },
    {
      id: 'sess-1',
      name: 'report.md',
      path: USED_PATH,
      relative: 'out/report.md',
      ext: 'md',
      kind: 'doc',
      bytes: 2048,
      session: '季度审计',
      sessionId: 'sess-1',
      at: '2026-11-20T10:05:00Z',
      source: 'session',
    },
  ],
  stats: {
    assets: 2,
    bytes: 20_480,
    weekAdded: 1,
    sessions: 1,
    imported: 1,
    byKind: { doc: 2 },
  },
  root: 'D:/anvil/library',
}

function installHost(run: () => Promise<unknown> = async () => view) {
  const calls: string[] = []
  const internals = {
    invoke: async (command: string, args?: Record<string, unknown>) => {
      calls.push(command)
      if (command === 'library_overview') return run()
      if (command === 'library_preview') {
        return String(args?.path ?? '').toLowerCase().endsWith('.html')
          ? '<!doctype html><html><body><h1>Pricing</h1><p>三个档位</p></body></html>'
          : '# 季度留存复核'
      }
      if (command === 'session_list') return { sessions: [], total: 0 }
      if (command === 'session_projects') return []
      return null
    },
  }
  ;(window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__ =
    internals as unknown as TauriInternals
  return calls
}

function renderLibrary() {
  return render(
    <MemoryRouter initialEntries={['/library']}>
      <AppRoutes />
    </MemoryRouter>,
  )
}

beforeEach(() => {
  window.localStorage.clear()
  document.documentElement.lang = 'zh-CN'
})

afterEach(() => {
  cleanup()
  delete (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__
})

describe('library truncation contract', () => {
  it('lets the shortened path end with an ellipsis instead of overflowing', () => {
    const css = readFileSync(resolve(process.cwd(), 'src/pages/library/library.css'), 'utf8')
    const block = css.slice(css.indexOf('.lib-sub-path {'))
    const body = block.slice(0, block.indexOf('}'))
    expect(body).toContain('text-overflow: ellipsis')
    expect(body).toContain('max-width: 100%')
    expect(body).toContain('white-space: nowrap')
  })
})

describe('library live cards', () => {
  it('shortens an imported path in the middle and keeps the full value on hover', async () => {
    installHost()
    renderLibrary()
    await waitFor(() => expect(screen.getAllByTestId('library-card')).toHaveLength(2))
    const imported = screen.getAllByTestId('library-card')[0]
    const path = imported.querySelector('.lib-sub-path') as HTMLElement
    expect(path).toHaveAttribute('title', IMPORTED_PATH)
    // Both ends survive the ellipsis: the root and the file name.
    expect(path.textContent?.startsWith('D:\\anvil\\library\\')).toBe(true)
    expect(path.textContent).toContain('…')
    expect(path.textContent?.endsWith('.md')).toBe(true)
    expect(path.textContent).not.toBe(IMPORTED_PATH)
    // The redundant "library" label is gone from the line; size and time stay.
    expect(imported.querySelector('.lib-sub')?.textContent).toContain('18 KB')
    expect(imported.querySelector('.lib-name')).toHaveAttribute(
      'title',
      'quarterly-retention-review-plan-with-a-very-long-name.md',
    )

    // A session-produced file still points at its chat, not at a path.
    const fromSession = screen.getAllByTestId('library-card')[1]
    expect(fromSession.querySelector('.lib-sub-path')).toBeNull()
    expect(fromSession.querySelector('.lib-sub')).toHaveTextContent('季度审计 · 2.0 KB')
  })

  it('keeps the single open entry on the card and reads the full path in the detail', async () => {
    const user = userEvent.setup()
    installHost()
    renderLibrary()
    await waitFor(() => expect(screen.getAllByTestId('library-card')).toHaveLength(2))
    const imported = screen.getAllByTestId('library-card')[0]
    // Exactly one way in: the card's existing open button.
    expect(within(imported).getAllByRole('button')).toHaveLength(1)
    await user.click(
      within(imported).getByRole('button', {
        name: '打开 quarterly-retention-review-plan-with-a-very-long-name.md',
      }),
    )
    const dialog = await screen.findByRole('dialog', {
      name: 'quarterly-retention-review-plan-with-a-very-long-name.md',
    })
    expect(dialog).toHaveTextContent(IMPORTED_PATH)
  })

  it('previews an HTML artifact as a page and lets the reader switch to its source', async () => {
    const user = userEvent.setup()
    const htmlAsset = {
      id: 'page-1',
      name: 'pricing.html',
      path: 'D:/proj/out/pricing.html',
      relative: 'out/pricing.html',
      ext: 'html',
      kind: 'page' as const,
      bytes: 1200,
      session: '季度审计',
      sessionId: 'sess-1',
      at: '2026-11-21T10:05:00Z',
      source: 'session',
    }
    installHost(async () => ({ ...view, assets: [htmlAsset, ...view.assets] }))
    renderLibrary()
    await waitFor(() => expect(screen.getAllByTestId('library-card')).toHaveLength(3))
    const card = screen.getAllByTestId('library-card')[0]
    await user.click(within(card).getByRole('button', { name: '打开 pricing.html' }))
    const dialog = await screen.findByRole('dialog', { name: 'pricing.html' })

    const preview = within(dialog).getByTestId('library-html-preview')
    const frame = preview.querySelector('iframe') as HTMLIFrameElement
    expect(frame).not.toBeNull()
    expect(frame.getAttribute('sandbox')).toBe('')
    expect(frame.getAttribute('srcdoc')).toContain('<h1>Pricing</h1>')

    await user.click(within(dialog).getByTestId('library-html-source-tab'))
    expect(within(dialog).queryByTestId('library-html-preview')).toBeNull()
    expect(within(dialog).getByTestId('library-html-source')).toHaveTextContent('<h1>Pricing</h1>')

    await user.click(within(dialog).getByTestId('library-html-preview-tab'))
    expect(within(dialog).getByTestId('library-html-preview').querySelector('iframe')).not.toBeNull()
  })

  it('says it is still reading while the host has not answered', async () => {
    let finish: (value: unknown) => void = () => undefined
    const pending = new Promise((resolve) => {
      finish = resolve
    })
    installHost(() => pending)
    renderLibrary()
    expect(await screen.findByText('正在读取…')).toBeInTheDocument()
    finish(view)
    await waitFor(() => expect(screen.getAllByTestId('library-card')).toHaveLength(2))
  })
})
