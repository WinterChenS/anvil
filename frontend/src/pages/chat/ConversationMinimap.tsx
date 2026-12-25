import {
  memo,
  useEffect,
  useRef,
  useState,
  type PointerEvent as ReactPointerEvent,
  type RefObject,
} from 'react'
import { useI18n } from '../../i18n/LanguageProvider'

/**
 * One user + assistant round, in transcript order.
 *
 * `id` is the value the transcript puts on `data-turn-anchor` for the first
 * element of the round; the minimap never guesses positions from indices.
 */
export interface MinimapTurn {
  id: string
  /** The reader's question, verbatim. The preview trims it with CSS. */
  title: string
  /** Local clock, already formatted by the page. */
  time?: string
  /** The answer is still arriving. */
  streaming?: boolean
}

export interface ConversationMinimapProps {
  turns: MinimapTurn[]
  /** The element that scrolls the transcript. */
  containerRef: RefObject<HTMLElement | null>
  /** Upper bound for the strip so a very long session stays a rail. */
  maxHeight?: number
  /** The reader moved the transcript through the rail with the wheel. */
  onReaderScroll?: (delta: number) => void
  /** The reader jumped to a turn by clicking its bar. */
  onReaderJump?: () => void
}

/** A single round is not worth a navigation rail. */
const MIN_TURNS = 2
/** Unmagnified bar width; the dock effect grows it to `BASE_WIDTH * MAX_SCALE`. */
const BASE_WIDTH = 13
const MAX_SCALE = 1.9
/** How quickly the magnification falls off with distance, in pixels. */
const SIGMA = 26
/** Distance from the top of the viewport that counts as "reading this turn". */
const ACTIVE_OFFSET = 88

/**
 * A vertical rail of one bar per conversation round.
 *
 * It is deliberately a controller, not content: it floats over the right edge,
 * reserves no layout space, and stays quiet until the pointer arrives. Moving
 * over the rail grows the nearest bars (macOS Dock style), hovering a bar shows
 * the question it belongs to, clicking scrolls there, and scrolling the
 * transcript highlights the bar for the round being read.
 */
export const ConversationMinimap = memo(function ConversationMinimap({
  turns,
  containerRef,
  maxHeight = 460,
  onReaderScroll,
  onReaderJump,
}: ConversationMinimapProps) {
  const { t } = useI18n()
  const [active, setActive] = useState(0)
  const [hovered, setHovered] = useState<number | null>(null)
  const [pointerY, setPointerY] = useState<number | null>(null)
  const [viewportHeight, setViewportHeight] = useState(0)
  const navRef = useRef<HTMLElement | null>(null)
  const listRef = useRef<HTMLDivElement | null>(null)

  const count = turns.length
  // A different conversation can have fewer rounds than the last one; never
  // leave the rail pointing past its own end.
  const activeIndex = Math.min(active, Math.max(0, count - 1))
  // The page rebuilds `turns` on every streamed token. The spy only cares
  // about identity and order, so it re-subscribes when the *rounds* change,
  // not when their labels do.
  const turnsRef = useRef(turns)
  turnsRef.current = turns
  const signature = turns.map((turn) => turn.id).join('|')

  // The rail has to shrink when the window does, and grow again when the
  // answer pane is resized by dragging the rail handle.
  useEffect(() => {
    const node = containerRef.current
    if (!node) return
    const measure = () => setViewportHeight(node.clientHeight)
    measure()
    if (typeof ResizeObserver === 'undefined') return
    const observer = new ResizeObserver(measure)
    observer.observe(node)
    return () => observer.disconnect()
  }, [containerRef])

  // Scroll spy. One pass builds an id → element map, so a hundred-round
  // transcript costs one query and a hundred rect reads per frame at most,
  // scheduled once per animation frame.
  useEffect(() => {
    const node = containerRef.current
    if (!node || signature === '') return
    // New session or new round: the old hover belongs to a transcript that is
    // no longer on screen.
    setHovered(null)
    setPointerY(null)
    let frame = 0
    const read = () => {
      frame = 0
      const anchors = new Map<string, HTMLElement>()
      node.querySelectorAll<HTMLElement>('[data-turn-anchor]').forEach((element) => {
        const id = element.dataset.turnAnchor
        if (id && !anchors.has(id)) anchors.set(id, element)
      })
      const top = node.getBoundingClientRect().top
      let next = 0
      const rounds = turnsRef.current
      for (let index = 0; index < rounds.length; index += 1) {
        const element = anchors.get(rounds[index].id)
        if (!element) continue
        if (element.getBoundingClientRect().top - top <= ACTIVE_OFFSET) next = index
      }
      // At the very bottom the newest question is usually above the fold, so
      // the geometric answer would keep pointing at the previous round.
      if (node.scrollTop + node.clientHeight >= node.scrollHeight - 8) {
        for (let index = rounds.length - 1; index >= 0; index -= 1) {
          if (anchors.has(rounds[index].id)) {
            next = Math.max(next, index)
            break
          }
        }
      }
      setActive((current) => (current === next ? current : next))
    }
    const schedule = () => {
      if (!frame) frame = window.requestAnimationFrame(read)
    }
    node.addEventListener('scroll', schedule, { passive: true })
    const observer = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(schedule)
    observer?.observe(node)
    const inner = node.firstElementChild
    if (inner) observer?.observe(inner)
    schedule()
    return () => {
      node.removeEventListener('scroll', schedule)
      observer?.disconnect()
      if (frame) window.cancelAnimationFrame(frame)
    }
  }, [containerRef, signature])

  // The rail floats over the transcript's right edge, scrollbar gutter included.
  // A wheel that lands there has to move the conversation: without this the
  // edge is a dead zone, and a long answer reads as "it will not scroll".
  useEffect(() => {
    const rail = navRef.current
    const scroller = containerRef.current
    if (!rail || !scroller) return
    const onWheel = (event: WheelEvent) => {
      if (event.deltaY === 0) return
      // Wheel deltas are not always pixels: Windows mice and some webviews
      // report lines or pages. Converting keeps one notch proportional to the
      // content instead of tiny (or jumping many turns at once).
      const unit =
        event.deltaMode === 1 ? 16 : event.deltaMode === 2 ? scroller.clientHeight || 400 : 1
      const delta = event.deltaY * unit
      if (!Number.isFinite(delta) || delta === 0) return
      onReaderScroll?.(delta)
      const max = Math.max(0, scroller.scrollHeight - scroller.clientHeight)
      const next = Math.max(0, Math.min(max, scroller.scrollTop + delta))
      scroller.scrollTop = next
      event.preventDefault()
      // A wheel over the rail scrolls the transcript; it must never also be
      // interpreted as a click on whichever turn happens to sit under it.
      event.stopPropagation()
    }
    rail.addEventListener('wheel', onWheel, { passive: false })
    return () => rail.removeEventListener('wheel', onWheel)
  }, [containerRef, signature, onReaderScroll])

  if (count < MIN_TURNS) return null

  // Geometry. `slot` is the vertical pitch; bars never re-flow when one of
  // them grows, so the dock effect does not push its neighbours around.
  const strip = Math.max(40, Math.min((viewportHeight || 320) * 0.58, maxHeight))
  const slot = Math.max(2.5, Math.min(11, strip / count))
  const gap = Math.max(0.9, Math.min(5, slot * 0.42))
  const barHeight = Math.max(1.2, Math.min(3, slot - gap))

  const scaleAt = (index: number) => {
    if (pointerY === null) return 1
    const centre = (index + 0.5) * slot
    const distance = Math.abs(pointerY - centre)
    if (distance > SIGMA * 3) return 1
    return 1 + (MAX_SCALE - 1) * Math.exp(-(distance * distance) / (2 * SIGMA * SIGMA))
  }

  const track = (event: ReactPointerEvent<HTMLElement>) => {
    const rect = listRef.current?.getBoundingClientRect()
    if (!rect || rect.height === 0) return
    const y = Math.max(0, Math.min(rect.height, event.clientY - rect.top))
    setPointerY(y)
    setHovered(Math.max(0, Math.min(count - 1, Math.floor(y / slot))))
  }

  const leave = () => {
    setPointerY(null)
    setHovered(null)
  }

  const jump = (index: number) => {
    const node = containerRef.current
    const turn = turns[index]
    if (!node || !turn) return
    // Highlight immediately: waiting for the smooth scroll to land would make
    // the click feel unacknowledged while the transcript glides.
    setActive(index)
    const element = Array.from(node.querySelectorAll<HTMLElement>('[data-turn-anchor]')).find(
      (candidate) => candidate.dataset.turnAnchor === turn.id,
    )
    if (!element) return
    // A transcript that already fits needs no scroll — and a layout-less host
    // (tests) has no boxes to measure.
    if (node.scrollHeight <= node.clientHeight) return
    const top =
      node.scrollTop + element.getBoundingClientRect().top - node.getBoundingClientRect().top - 18
    const target = Math.max(0, top)
    onReaderJump?.()
    try {
      if (typeof node.scrollTo === 'function') {
        node.scrollTo({ top: target, behavior: 'smooth' })
      } else {
        node.scrollTop = target
      }
    } catch {
      node.scrollTop = target
    }
  }

  const previewIndex = hovered ?? -1
  const preview = previewIndex >= 0 ? turns[previewIndex] : null
  const previewTitle = (turn: MinimapTurn) =>
    turn.title.length > 80 ? `${turn.title.slice(0, 80)}…` : turn.title

  return (
    <nav
      className="chat-minimap"
      aria-label={t('chat.minimap.label')}
      data-testid="chat-minimap"
      ref={navRef}
      onPointerMove={track}
      onPointerLeave={leave}
    >
      <div
        className="chat-minimap-track"
        ref={listRef}
        style={{ height: `${slot * count}px` }}
      >
        {turns.map((turn, index) => {
          const scale = scaleAt(index)
          const isActive = index === activeIndex
          const isHovered = index === hovered
          return (
            <button
              key={turn.id}
              type="button"
              className={`chat-minimap-item${isActive ? ' is-active' : ''}${
                isHovered ? ' is-hovered' : ''
              }${turn.streaming ? ' is-streaming' : ''}`}
              style={{ height: `${slot}px` }}
              data-testid="chat-minimap-turn"
              data-active={isActive ? 'true' : undefined}
              aria-current={isActive ? 'true' : undefined}
              aria-label={t('chat.minimap.jump', {
                index: index + 1,
                title: previewTitle(turn),
              })}
              onPointerEnter={() => setHovered(index)}
              onClick={() => jump(index)}
            >
              <span
                className="chat-minimap-bar"
                style={{
                  width: `${BASE_WIDTH * scale}px`,
                  height: `${barHeight * (1 + (scale - 1) * 0.4)}px`,
                }}
              />
            </button>
          )
        })}
      </div>
      {preview ? (
        <div
          className="chat-minimap-preview"
          data-testid="chat-minimap-preview"
          style={{ top: `${(previewIndex + 0.5) * slot}px` }}
        >
          <div className="chat-minimap-preview-head">
            <span>{t('chat.minimap.turn', { index: previewIndex + 1, total: count })}</span>
            {preview.time ? <span className="mono">{preview.time}</span> : null}
            {preview.streaming ? (
              <span className="chat-minimap-live">{t('chat.minimap.streaming')}</span>
            ) : null}
          </div>
          <p>{previewTitle(preview)}</p>
        </div>
      ) : null}
    </nav>
    )
})
