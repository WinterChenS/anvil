import { describe, expect, it } from 'vitest'
import { formatTokenAmount } from '../tokens'

describe('formatTokenAmount', () => {
  it('advances through k, m and b as the count grows', () => {
    expect(formatTokenAmount(80)).toBe('80')
    expect(formatTokenAmount(999)).toBe('999')
    expect(formatTokenAmount(1_000)).toBe('1k')
    expect(formatTokenAmount(1_200)).toBe('1.2k')
    expect(formatTokenAmount(12_500)).toBe('12.5k')
    expect(formatTokenAmount(2_000_000)).toBe('2m')
    expect(formatTokenAmount(1_700_000_000)).toBe('1.7b')
  })

  it('promotes after rounding instead of printing 1000m', () => {
    expect(formatTokenAmount(999_950_000)).toBe('1b')
  })
})
