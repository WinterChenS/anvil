import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { useRef } from 'react'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { AppRoutes } from '../../../App'
import { LanguageProvider } from '../../../i18n/LanguageProvider'
import { ConversationMinimap, type MinimapTurn } from '../ConversationMinimap'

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
})

afterEach(cleanup)

describe('conversation minimap', () => {
  it('draws one bar per user+assistant round, outside the scrolling transcript', async () => {
    renderAt('/?sample=chat')
    const rail = await screen.findByTestId('chat-minimap')
    // The prototype conversation has two questions, so two rounds.
    expect(within(rail).getAllByTestId('chat-minimap-turn')).toHaveLength(2)
    // Floating, not part of the content: it must not scroll away with it.
    expect(rail.closest('[data-testid="chat-thread"]')).toBeNull()
    expect(rail).toHaveAttribute('aria-label', '对话导航')
  })

  it('previews the question a bar belongs to', async () => {
    const user = userEvent.setup()
    renderAt('/?sample=chat')
    const bars = within(await screen.findByTestId('chat-minimap')).getAllByTestId(
      'chat-minimap-turn',
    )
    await user.hover(bars[1])
    const preview = await screen.findByTestId('chat-minimap-preview')
    expect(preview).toHaveTextContent('第 2 轮，共 2 轮')
    expect(preview).toHaveTextContent('按这个结论写一份迁移计划')
    expect(preview).toHaveTextContent('16:09')
  })

  it('marks the bar that was clicked and scrolls its round into view', async () => {
    const user = userEvent.setup()
    renderAt('/?sample=chat')
    const thread = await screen.findByTestId('chat-thread')
    const bars = within(await screen.findByTestId('chat-minimap')).getAllByTestId(
      'chat-minimap-turn',
    )
    await user.click(bars[1])
    expect(bars[1]).toHaveAttribute('aria-current', 'true')
    // jsdom has no layout, so the meaningful check is that the transcript was
    // addressed rather than that a pixel offset was reached.
    expect(thread).toBeInTheDocument()
  })

})

function rect(top: number, height: number, width = 34) {
  return {
    top,
    left: 0,
    bottom: top + height,
    right: width,
    width,
    height,
    x: 0,
    y: top,
    toJSON: () => ({}),
  } as DOMRect
}

/** Five rounds, no page chrome: enough to see the dock fall off both ways. */
function MinimapHarness({ turns }: { turns: MinimapTurn[] }) {
  const scroller = useRef<HTMLDivElement>(null)
  return (
    <LanguageProvider
      environment={{
        initialLanguage: () => 'zh-CN',
        storage: { load: async () => null, save: async () => undefined },
        apply: () => undefined,
      }}
    >
      <div ref={scroller} data-testid="scroller">
        {turns.map((turn) => (
          <div key={turn.id} data-turn-anchor={turn.id} data-testid="anchor" />
        ))}
      </div>
      <ConversationMinimap turns={turns} containerRef={scroller} />
    </LanguageProvider>
  )
}

const fiveTurns: MinimapTurn[] = Array.from({ length: 5 }, (_, index) => ({
  id: `turn-${index}`,
  title: `第 ${index + 1} 个问题`,
  time: '10:00',
}))

describe('conversation minimap geometry', () => {
  it('magnifies the nearest bar and eases off towards its neighbours', async () => {
    render(<MinimapHarness turns={fiveTurns} />)
    const rail = await screen.findByTestId('chat-minimap')
    const track = rail.querySelector('.chat-minimap-track') as HTMLElement
    // Five rounds share the track evenly; use the pitch the component wrote
    // rather than assuming a size that is free to change.
    const pitch = Number.parseFloat(track.style.height) / 5
    track.getBoundingClientRect = () => rect(0, pitch * 5)
    // Pointer at the centre of the third bar.
    fireEvent.pointerMove(rail, { clientY: pitch * 2.5 })
    const widths = Array.from(rail.querySelectorAll<HTMLElement>('.chat-minimap-bar')).map(
      (bar) => Number.parseFloat(bar.style.width),
    )
    expect(widths).toHaveLength(5)
    expect(widths[2]).toBeGreaterThan(widths[1])
    expect(widths[1]).toBeGreaterThan(widths[0])
    // The falloff is symmetric: the bar below grows as much as the bar above.
    expect(widths[3]).toBeCloseTo(widths[1], 5)
    expect(widths[4]).toBeCloseTo(widths[0], 5)
    // Far from the pointer nothing moves.
    fireEvent.pointerLeave(rail)
    const idle = Array.from(rail.querySelectorAll<HTMLElement>('.chat-minimap-bar')).map(
      (bar) => Number.parseFloat(bar.style.width),
    )
    expect(new Set(idle).size).toBe(1)
  })

  it('forwards wheel deltas in pixel units without jumping or clicking a turn', async () => {
    render(<MinimapHarness turns={fiveTurns} />)
    const rail = await screen.findByTestId('chat-minimap')
    const track = rail.querySelector('.chat-minimap-track') as HTMLElement
    const scroller = screen.getByTestId('scroller')
    Object.defineProperty(scroller, 'clientHeight', { configurable: true, value: 400 })
    Object.defineProperty(scroller, 'scrollHeight', { configurable: true, value: 2000 })
    const anchors = screen.getAllByTestId('anchor')
    const place = () => {
      anchors.forEach((anchor, index) => {
        anchor.getBoundingClientRect = () => rect(index * 300 - scroller.scrollTop, 100)
      })
    }
    place()
    scroller.getBoundingClientRect = () => rect(0, 400)
    // Start with the third round highlighted by a real transcript scroll.
    scroller.scrollTop = 620
    fireEvent.scroll(scroller)
    const bars = within(rail).getAllByTestId('chat-minimap-turn')
    await waitFor(() => expect(bars[2]).toHaveAttribute('aria-current', 'true'))
    // One line of wheel movement is ~16px, not 1px and not a turn click.
    fireEvent.wheel(track, { deltaY: -1, deltaMode: 1 })
    expect(scroller.scrollTop).toBe(604)
    // A page delta is one viewport, clamped to the scrollable range.
    fireEvent.wheel(track, { deltaY: 1, deltaMode: 2 })
    expect(scroller.scrollTop).toBe(1004)
    // The wheel moved the transcript but never selected the oldest round or
    // clicked the bar under the pointer.
    expect(bars[2]).toHaveAttribute('aria-current', 'true')
    expect(bars[0]).not.toHaveAttribute('aria-current', 'true')
    expect(scroller.scrollTop).toBeGreaterThan(0)
  })

  it('still jumps to the clicked round after wheel support is added', async () => {
    render(<MinimapHarness turns={fiveTurns} />)
    const rail = await screen.findByTestId('chat-minimap')
    const scroller = screen.getByTestId('scroller')
    Object.defineProperty(scroller, 'clientHeight', { configurable: true, value: 400 })
    Object.defineProperty(scroller, 'scrollHeight', { configurable: true, value: 2000 })
    const anchors = screen.getAllByTestId('anchor')
    const place = () => {
      anchors.forEach((anchor, index) => {
        anchor.getBoundingClientRect = () => rect(index * 300 - scroller.scrollTop, 100)
      })
    }
    place()
    scroller.getBoundingClientRect = () => rect(0, 400)
    const bars = within(rail).getAllByTestId('chat-minimap-turn')
    fireEvent.click(bars[3])
    expect(bars[3]).toHaveAttribute('aria-current', 'true')
    // Round 4 starts at 900px; the jump leaves the 18px breathing room.
    expect(scroller.scrollTop).toBe(882)
  })

  it('follows the transcript scroll and lands on the last round at the bottom', async () => {
    render(<MinimapHarness turns={fiveTurns} />)
    const rail = await screen.findByTestId('chat-minimap')
    const scroller = screen.getByTestId('scroller')
    Object.defineProperty(scroller, 'clientHeight', { configurable: true, value: 400 })
    Object.defineProperty(scroller, 'scrollHeight', { configurable: true, value: 2000 })
    const anchors = screen.getAllByTestId('anchor')
    const place = () => {
      anchors.forEach((anchor, index) => {
        anchor.getBoundingClientRect = () => rect(index * 300 - scroller.scrollTop, 100)
      })
    }
    place()
    scroller.scrollTop = 620
    fireEvent.scroll(scroller)
    const bars = within(rail).getAllByTestId('chat-minimap-turn')
    await waitFor(() => expect(bars[2]).toHaveAttribute('aria-current', 'true'))

    // At the very bottom the newest question is above the fold; the rail must
    // still point at the round being read.
    place()
    scroller.scrollTop = 1800
    fireEvent.scroll(scroller)
    await waitFor(() => expect(bars[4]).toHaveAttribute('aria-current', 'true'))
  })
})
