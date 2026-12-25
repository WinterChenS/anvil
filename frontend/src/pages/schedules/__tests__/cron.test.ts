import { describe, expect, it } from 'vitest'
import { formatNextRun, nextCronRun, parseCron } from '../cron'

const iso = (date: Date | null) => date?.toISOString() ?? null

describe('cron parsing', () => {
  it('parses wildcards, lists, ranges and steps like the host', () => {
    const cron = parseCron('0,30 9-18/3 * * 1-5')
    expect(cron).not.toBeNull()
    expect(cron?.minutes).toEqual([0, 30])
    expect(cron?.hours).toEqual([9, 12, 15, 18])
    expect(cron?.days).toEqual(Array.from({ length: 31 }, (_, index) => index + 1))
    expect(cron?.months).toEqual(Array.from({ length: 12 }, (_, index) => index + 1))
    expect(cron?.weekdays).toEqual([1, 2, 3, 4, 5])
    expect(cron?.dayRestricted).toBe(false)
    expect(cron?.weekdayRestricted).toBe(true)
  })

  it('treats a single value with a step as running to the end of the field', () => {
    const cron = parseCron('5/15 * * * *')
    expect(cron?.minutes).toEqual([5, 20, 35, 50])
  })

  it('treats day-of-month and day-of-week as restricted only when not wildcard', () => {
    const both = parseCron('0 0 1 * 1')
    expect(both?.dayRestricted).toBe(true)
    expect(both?.weekdayRestricted).toBe(true)
    const stepWildcard = parseCron('0 0 */2 * *')
    expect(stepWildcard?.dayRestricted).toBe(false)
  })

  it('normalises Sunday written as 7', () => {
    const zero = parseCron('0 10 * * 0')
    const seven = parseCron('0 10 * * 7')
    expect(seven?.weekdays).toEqual([0])
    expect(seven?.weekdays).toEqual(zero?.weekdays)
  })

  it('rejects malformed or out-of-range expressions', () => {
    for (const expression of [
      '',
      '0 9 * *',
      '0 9 * * * *',
      '60 9 * * *',
      '0 24 * * *',
      '0 9 0 * *',
      '0 9 32 * *',
      '0 9 * 0 *',
      '0 9 * 13 *',
      '0 9 * * 8',
      '*/0 9 * * *',
      '0 9 * * */-1',
      '0 9 * * 1,,2',
      '0 9 5-1 * *',
      '0 9 * * abc',
      '-1 9 * * *',
    ]) {
      expect(parseCron(expression), expression).toBeNull()
    }
  })
})

describe('next cron run', () => {
  it('fires on the local weekday wall clock and skips the weekend', () => {
    const friday = new Date('2026-11-20T00:30:00Z')
    expect(iso(nextCronRun('0 9 * * 1-5', friday, 480))).toBe('2026-11-20T01:00:00.000Z')

    const saturday = new Date('2026-11-21T02:00:00Z')
    expect(iso(nextCronRun('0 9 * * 1-5', saturday, 480))).toBe('2026-11-23T01:00:00.000Z')
  })

  it('runs every fifteen minutes, strictly after the current minute', () => {
    expect(iso(nextCronRun('*/15 * * * *', new Date('2026-12-26T08:07:00Z'), 0))).toBe(
      '2026-12-26T08:15:00.000Z',
    )
    expect(iso(nextCronRun('*/15 * * * *', new Date('2026-12-26T08:15:00Z'), 0))).toBe(
      '2026-12-26T08:30:00.000Z',
    )
    expect(iso(nextCronRun('*/15 * * * *', new Date('2026-12-26T23:50:00Z'), 0))).toBe(
      '2026-12-27T00:00:00.000Z',
    )
  })

  it('crosses month and year boundaries', () => {
    expect(iso(nextCronRun('0 0 1 1 *', new Date('2026-12-31T12:00:00Z'), 0))).toBe(
      '2027-01-01T00:00:00.000Z',
    )
    expect(iso(nextCronRun('0 23 * * *', new Date('2026-12-26T23:30:00Z'), 0))).toBe(
      '2026-12-27T23:00:00.000Z',
    )
  })

  it('applies the same UTC offset the host saves', () => {
    // 23:30 UTC is 07:30 at UTC+8 on Dec 26; 09:00 local is 01:00 UTC.
    expect(iso(nextCronRun('0 9 * * *', new Date('2026-12-25T23:30:00Z'), 480))).toBe(
      '2026-12-26T01:00:00.000Z',
    )
  })

  it('uses Sunday 7 and the DOM/DOW OR rule', () => {
    expect(iso(nextCronRun('0 10 * * 7', new Date('2026-11-21T00:00:00Z'), 0))).toBe(
      '2026-11-22T10:00:00.000Z',
    )
    // The 1st of the month OR any Monday: the next Monday wins before Dec 1.
    expect(iso(nextCronRun('0 0 1 * 1', new Date('2026-11-24T00:00:00Z'), 0))).toBe(
      '2026-11-30T00:00:00.000Z',
    )
    // Only DOM restricted: the 15th, not the next matching weekday.
    expect(iso(nextCronRun('0 0 15 * *', new Date('2026-11-20T00:00:00Z'), 0))).toBe(
      '2026-12-15T00:00:00.000Z',
    )
    // Only DOW restricted: Monday, regardless of the day number.
    expect(iso(nextCronRun('0 0 * * 1', new Date('2026-11-20T00:00:00Z'), 0))).toBe(
      '2026-11-23T00:00:00.000Z',
    )
  })

  it('returns null when no date matches within a year', () => {
    expect(nextCronRun('0 4 31 2 *', new Date('2026-12-26T00:00:00Z'), 0)).toBeNull()
    expect(nextCronRun('0 0 31 2 *', new Date('2026-12-26T00:00:00Z'), 0)).toBeNull()
    expect(nextCronRun('not a cron', new Date('2026-12-26T00:00:00Z'), 0)).toBeNull()
  })
})

describe('next run formatting', () => {
  it('formats a localized numeric date and time', () => {
    const date = new Date(2026, 11, 26, 9, 0)
    expect(formatNextRun(date, 'zh-CN')).toBe('12/26 09:00')
    const en = formatNextRun(date, 'en-US')
    expect(en).toContain('12/26')
    expect(en).toMatch(/09:00/)
  })

  it('returns an empty string for an invalid date', () => {
    expect(formatNextRun(new Date('invalid'), 'zh-CN')).toBe('')
  })
})
