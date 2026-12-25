import { describe, expect, it } from 'vitest'
import {
  daysInMonth,
  defaultDayForMonth,
  formatDayHeading,
  formatLocalTime,
  intensityLevel,
  isLeapYear,
  leadingBlanks,
  localDayKey,
  localMonthKey,
  monthDays,
  monthTitle,
  shiftMonth,
  weekdayLabels,
} from '../calendar'

describe('schedule calendar helpers', () => {
  it('derives local day and month keys without drifting through UTC', () => {
    const lateEvening = new Date(2026, 10, 30, 23, 45)
    expect(localDayKey(lateEvening)).toBe('2026-11-30')
    expect(localMonthKey(lateEvening)).toBe('2026-11')

    const earlyMorning = new Date(2026, 0, 1, 0, 5)
    expect(localDayKey(earlyMorning)).toBe('2026-01-01')
    expect(localMonthKey(earlyMorning)).toBe('2026-01')
  })

  it('handles leap years and month lengths', () => {
    expect(isLeapYear(2024)).toBe(true)
    expect(isLeapYear(2100)).toBe(false)
    expect(isLeapYear(2000)).toBe(true)
    expect(daysInMonth(2024, 2)).toBe(29)
    expect(daysInMonth(2025, 2)).toBe(28)
    expect(daysInMonth(2026, 4)).toBe(30)
    expect(daysInMonth(2026, 12)).toBe(31)
    expect(monthDays('2024-02')).toHaveLength(29)
    expect(monthDays('2024-02')[28]).toBe('2024-02-29')
  })

  it('places Monday as the first column of the month grid', () => {
    expect(leadingBlanks(2024, 1)).toBe(0) // 2024-01-01 was a Monday
    expect(leadingBlanks(2024, 2)).toBe(3) // Thursday
    expect(leadingBlanks(2026, 11)).toBe(6) // Sunday
    expect(leadingBlanks(2026, 12)).toBe(1) // Tuesday
  })

  it('shifts months across year boundaries in both directions', () => {
    expect(shiftMonth('2026-12', 1)).toBe('2027-01')
    expect(shiftMonth('2026-01', -1)).toBe('2025-12')
    expect(shiftMonth('2026-11', 2)).toBe('2027-01')
    expect(shiftMonth('2026-11', -12)).toBe('2025-11')
  })

  it('chooses today only when it falls in the target month', () => {
    const today = new Date(2026, 5, 15, 10, 0)
    expect(defaultDayForMonth('2026-06', today)).toBe('2026-06-15')
    expect(defaultDayForMonth('2026-07', today)).toBe('2026-07-01')
    expect(defaultDayForMonth('2025-12', today)).toBe('2025-12-01')
  })

  it('buckets run counts into five intensity levels', () => {
    expect(intensityLevel(0)).toBe(0)
    expect(intensityLevel(-3)).toBe(0)
    expect(intensityLevel(Number.NaN)).toBe(0)
    expect(intensityLevel(1)).toBe(1)
    expect(intensityLevel(2)).toBe(2)
    expect(intensityLevel(3)).toBe(2)
    expect(intensityLevel(4)).toBe(3)
    expect(intensityLevel(6)).toBe(3)
    expect(intensityLevel(7)).toBe(4)
    expect(intensityLevel(30)).toBe(4)
  })

  it('localizes month and weekday labels through Intl', () => {
    expect(monthTitle('2026-11', 'zh-CN')).toContain('2026')
    expect(monthTitle('2026-11', 'zh-CN')).toContain('11')
    expect(monthTitle('2026-11', 'en-US')).toContain('November 2026')

    const zh = weekdayLabels('zh-CN')
    const en = weekdayLabels('en-US')
    expect(zh).toHaveLength(7)
    expect(en).toHaveLength(7)
    expect(zh[0]).toBe('周一')
    expect(zh[6]).toBe('周日')
    expect(en[0]).toMatch(/^Mon/)
    expect(en[6]).toMatch(/^Sun/)
    expect(en.join('')).not.toMatch(/[\u4e00-\u9fff]/)

    const heading = formatDayHeading('2026-11-21', 'en-US')
    expect(heading).toContain('2026')
    expect(heading).toContain('21')
    expect(heading).not.toMatch(/[\u4e00-\u9fff]/)
  })

  it('formats local wall-clock times with Intl', () => {
    const stamp = new Date(2026, 10, 21, 9, 5).toISOString()
    expect(formatLocalTime(stamp, 'zh-CN')).toBe('09:05')
    expect(formatLocalTime(stamp, 'en-US')).toBe('09:05')
    expect(formatLocalTime('not-a-date', 'zh-CN')).toBe('')
  })
})
