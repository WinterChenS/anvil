// Pure local-calendar helpers for the monthly schedule run calendar.
//
// Everything here works on the viewer's local wall clock: a run near midnight
// UTC belongs to the local day, so month/day keys must never be derived from
// `toISOString()` (which is UTC). Components and tests share these helpers so
// leap years, cross-year navigation and locale labels have one implementation.

export interface ParsedMonth {
  year: number
  month: number
}

/** `YYYY-MM-DD` for a local calendar date. */
export function localDayKey(date: Date = new Date()): string {
  return `${date.getFullYear()}-${pad2(date.getMonth() + 1)}-${pad2(date.getDate())}`
}

/** `YYYY-MM` for a local calendar month. */
export function localMonthKey(date: Date = new Date()): string {
  return `${date.getFullYear()}-${pad2(date.getMonth() + 1)}`
}

function pad2(value: number): string {
  return String(value).padStart(2, '0')
}

export function isLeapYear(year: number): boolean {
  return (year % 4 === 0 && year % 100 !== 0) || year % 400 === 0
}

/** Number of days in a 1-based month. */
export function daysInMonth(year: number, month: number): number {
  if (month === 2) return isLeapYear(year) ? 29 : 28
  if ([4, 6, 9, 11].includes(month)) return 30
  return 31
}

export function parseMonthKey(month: string): ParsedMonth {
  const match = /^(\d{4})-(\d{2})$/.exec(month)
  if (!match) throw new Error(`invalid month key: ${month}`)
  const year = Number(match[1])
  const parsed = Number(match[2])
  if (parsed < 1 || parsed > 12) throw new Error(`invalid month key: ${month}`)
  return { year, month: parsed }
}

export function formatMonthKey(year: number, month: number): string {
  return `${String(year).padStart(4, '0')}-${pad2(month)}`
}

export function parseDayKey(day: string): { year: number; month: number; day: number } {
  const match = /^(\d{4})-(\d{2})-(\d{2})$/.exec(day)
  if (!match) throw new Error(`invalid day key: ${day}`)
  const year = Number(match[1])
  const month = Number(match[2])
  const date = Number(match[3])
  if (month < 1 || month > 12 || date < 1 || date > daysInMonth(year, month)) {
    throw new Error(`invalid day key: ${day}`)
  }
  return { year, month, day: date }
}

/** Shifts a `YYYY-MM` key by whole months, including across a year boundary. */
export function shiftMonth(monthKey: string, delta: number): string {
  const { year, month } = parseMonthKey(monthKey)
  const total = year * 12 + (month - 1) + delta
  const nextYear = Math.floor(total / 12)
  const nextMonth = ((total % 12) + 12) % 12 + 1
  return formatMonthKey(nextYear, nextMonth)
}

/**
 * Leading empty cells before the 1st when the week starts on Monday.
 * 0 = Monday … 6 = Sunday.
 */
export function leadingBlanks(year: number, month: number): number {
  const weekday = new Date(year, month - 1, 1).getDay()
  return (weekday + 6) % 7
}

/** Every in-month `YYYY-MM-DD` key, in calendar order. */
export function monthDays(monthKey: string): string[] {
  const { year, month } = parseMonthKey(monthKey)
  const count = daysInMonth(year, month)
  const days: string[] = []
  for (let day = 1; day <= count; day += 1) {
    days.push(`${formatMonthKey(year, month)}-${pad2(day)}`)
  }
  return days
}

/** Today when it falls in the target month, otherwise the 1st of that month. */
export function defaultDayForMonth(monthKey: string, today: Date = new Date()): string {
  parseMonthKey(monthKey)
  if (localMonthKey(today) === monthKey) return localDayKey(today)
  return `${monthKey}-01`
}

/** 0 (no runs) through 4 (busiest) buckets used by the calendar heat cells. */
export function intensityLevel(total: number): 0 | 1 | 2 | 3 | 4 {
  if (!Number.isFinite(total) || total <= 0) return 0
  if (total === 1) return 1
  if (total <= 3) return 2
  if (total <= 6) return 3
  return 4
}

/** Localized month heading, e.g. “November 2026” / “2026年11月”. */
export function monthTitle(monthKey: string, language: string): string {
  const { year, month } = parseMonthKey(monthKey)
  return new Intl.DateTimeFormat(language, {
    year: 'numeric',
    month: 'long',
  }).format(new Date(year, month - 1, 1))
}

/**
 * Short weekday headings Monday → Sunday in the viewer's language. Reference
 * dates start on a known Monday (2024-01-01) so the locale's own first-day
 * convention cannot rotate the heading.
 */
export function weekdayLabels(language: string): string[] {
  const formatter = new Intl.DateTimeFormat(language, { weekday: 'short' })
  return Array.from({ length: 7 }, (_, index) =>
    formatter.format(new Date(2024, 0, 1 + index)),
  )
}

/** Full localized date heading for the selected day. */
export function formatDayHeading(dayKey: string, language: string): string {
  const { year, month, day } = parseDayKey(dayKey)
  return new Intl.DateTimeFormat(language, {
    weekday: 'long',
    year: 'numeric',
    month: 'long',
    day: 'numeric',
  }).format(new Date(year, month - 1, day))
}

/** Local wall-clock `HH:mm` via Intl; empty string for an unparseable stamp. */
export function formatLocalTime(stamp: string, language: string): string {
  const time = Date.parse(stamp)
  if (!Number.isFinite(time)) return ''
  return new Intl.DateTimeFormat(language, {
    hour: '2-digit',
    minute: '2-digit',
    hourCycle: 'h23',
  }).format(new Date(time))
}
