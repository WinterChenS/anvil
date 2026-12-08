import { cleanup, render } from '@testing-library/react'
import { useRef } from 'react'
import { afterAll, afterEach, beforeAll, describe, expect, it } from 'vitest'
import {
  COMPOSER_MAX_HEIGHT,
  COMPOSER_MIN_HEIGHT,
  clampComposerHeight,
  readHeightBound,
  useAutoGrow,
} from '../useAutoGrow'

/**
 * jsdom has no layout, so `offsetHeight` is always 0. The sizer reports the
 * height its `data-h` says, which lets a test drive the measurement the way
 * the real stylesheet would.
 */
const original = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'offsetHeight')

beforeAll(() => {
  Object.defineProperty(HTMLElement.prototype, 'offsetHeight', {
    configurable: true,
    get(this: HTMLElement) {
      const declared = this.dataset.h
      return declared === undefined ? 0 : Number(declared)
    },
  })
})

afterAll(() => {
  if (original) Object.defineProperty(HTMLElement.prototype, 'offsetHeight', original)
  else delete (HTMLElement.prototype as unknown as { offsetHeight?: unknown }).offsetHeight
})

afterEach(() => cleanup())

function Field({ content }: { content: number }) {
  const field = useRef<HTMLTextAreaElement>(null)
  const sizer = useRef<HTMLDivElement>(null)
  useAutoGrow(field, sizer, String(content))
  return (
    <>
      <div ref={sizer} data-h={String(content)} />
      <textarea ref={field} data-testid="field" />
    </>
  )
}

describe('composer auto grow', () => {
  it('clamps content between the styled bounds, and never under the minimum', () => {
    expect(clampComposerHeight(120, 52, 240)).toBe(120)
    expect(clampComposerHeight(10, 52, 240)).toBe(52)
    expect(clampComposerHeight(900, 52, 240)).toBe(240)
    // A window shorter than the box: the minimum still wins, so the field can
    // never collapse to a strip.
    expect(clampComposerHeight(120, 200, 90)).toBe(200)
    expect(clampComposerHeight(Number.NaN, 52, 240)).toBe(52)
  })

  it('reads a pixel bound and ignores everything else', () => {
    expect(readHeightBound('52px')).toBe(52)
    expect(readHeightBound('12.5px')).toBe(12.5)
    expect(readHeightBound('none')).toBeNull()
    expect(readHeightBound('auto')).toBeNull()
    expect(readHeightBound('')).toBeNull()
    expect(readHeightBound('0px')).toBeNull()
  })

  it('writes the measured height, and follows the draft back down', () => {
    const { rerender, getByTestId } = render(<Field content={120} />)
    const field = getByTestId('field') as HTMLTextAreaElement
    expect(field.style.height).toBe('120px')
    expect(field.dataset.overflow).toBe('false')
    // Armed for the CSS transition only once a real height exists.
    expect(field.dataset.grown).toBe('true')

    rerender(<Field content={300} />)
    expect(field.style.height).toBe(`${COMPOSER_MAX_HEIGHT}px`)
    expect(field.dataset.overflow).toBe('true')

    // The whole point of the sizer: a shorter draft shrinks the box again.
    rerender(<Field content={70} />)
    expect(field.style.height).toBe('70px')
    expect(field.dataset.overflow).toBe('false')
  })

  it('falls back to the built-in bounds when no stylesheet answers', () => {
    const { getByTestId } = render(<Field content={0} />)
    const field = getByTestId('field') as HTMLTextAreaElement
    expect(field.style.height).toBe(`${COMPOSER_MIN_HEIGHT}px`)
  })
})
