import { describe, expect, it } from 'vitest'
import { formatElapsed } from '../time'

describe('live-turn elapsed clock', () => {
  it('keeps seconds below a minute', () => {
    expect(formatElapsed(0)).toBe('0s')
    expect(formatElapsed(59)).toBe('59s')
  })

  it('switches to minutes and seconds at a minute', () => {
    expect(formatElapsed(60)).toBe('1m 0s')
    expect(formatElapsed(125)).toBe('2m 5s')
    expect(formatElapsed(3599)).toBe('59m 59s')
  })

  it('switches to hours and minutes at an hour', () => {
    expect(formatElapsed(3600)).toBe('1h 0m')
    expect(formatElapsed(3725)).toBe('1h 2m')
    expect(formatElapsed(86_400)).toBe('24h 0m')
  })

  it('never shows a negative wait', () => {
    expect(formatElapsed(-9)).toBe('0s')
  })
})
