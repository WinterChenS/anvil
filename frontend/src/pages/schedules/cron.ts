// Five-field cron parsing and next-run calculation.
//
// The host owns the clock and stores cron schedules, so the dialog's preview
// must read the same wall clock: `minute hour day-of-month month day-of-week`
// with `*`, lists, ranges, `/step`, `7` as Sunday and the classic DOM/DOW OR
// rule when both are restricted. The offset passed in is the same UTC offset
// the host saves (`utcOffsetMinutes()`), so the hint matches actual firing.

export interface ParsedCron {
  minutes: number[]
  hours: number[]
  days: number[]
  months: number[]
  weekdays: number[]
  dayRestricted: boolean
  weekdayRestricted: boolean
}

const HORIZON_MINUTES = 366 * 24 * 60

function parseField(
  text: string,
  min: number,
  max: number,
): { values: number[]; restricted: boolean } | null {
  const values: number[] = []
  let restricted = false
  for (const rawPart of text.split(',')) {
    const part = rawPart.trim()
    if (!part) return null
    let range = part
    let step = 1
    const slash = part.indexOf('/')
    if (slash >= 0) {
      range = part.slice(0, slash)
      const stepText = part.slice(slash + 1)
      if (!/^\d+$/.test(stepText)) return null
      step = Number(stepText)
      if (!Number.isSafeInteger(step) || step <= 0) return null
    }
    let low: number
    let high: number
    if (range === '*') {
      low = min
      high = max
    } else {
      const dash = range.indexOf('-')
      if (dash >= 0) {
        const lowText = range.slice(0, dash)
        const highText = range.slice(dash + 1)
        if (!/^\d+$/.test(lowText) || !/^\d+$/.test(highText)) return null
        low = Number(lowText)
        high = Number(highText)
      } else {
        if (!/^\d+$/.test(range)) return null
        const single = Number(range)
        low = single
        // `5/15` means "from 5 to the end, every 15", like Vixie cron.
        high = step > 1 ? max : single
      }
    }
    if (!Number.isSafeInteger(low) || !Number.isSafeInteger(high)) return null
    if (low < min || high > max || low > high) return null
    if (range !== '*') restricted = true
    for (let value = low; value <= high; value += step) values.push(value)
  }
  values.sort((a, b) => a - b)
  const unique = values.filter((value, index) => index === 0 || value !== values[index - 1])
  if (unique.length === 0) return null
  return { values: unique, restricted }
}

/** Parse a five-field cron expression; returns `null` when invalid. */
export function parseCron(expression: string): ParsedCron | null {
  const fields = expression.trim().split(/\s+/).filter(Boolean)
  if (fields.length !== 5) return null
  const minutes = parseField(fields[0], 0, 59)
  if (!minutes) return null
  const hours = parseField(fields[1], 0, 23)
  if (!hours) return null
  const days = parseField(fields[2], 1, 31)
  if (!days) return null
  const months = parseField(fields[3], 1, 12)
  if (!months) return null
  const weekdays = parseField(fields[4], 0, 7)
  if (!weekdays) return null
  const normalizedWeekdays = Array.from(
    new Set(weekdays.values.map((weekday) => (weekday === 7 ? 0 : weekday))),
  ).sort((a, b) => a - b)
  return {
    minutes: minutes.values,
    hours: hours.values,
    days: days.values,
    months: months.values,
    weekdays: normalizedWeekdays,
    dayRestricted: days.restricted,
    weekdayRestricted: weekdays.restricted,
  }
}

/**
 * First minute strictly after `fromDate` on the schedule's wall clock, up to a
 * year ahead. Mirrors `Cron::next_after` in `crates/anvil-session/src/schedule.rs`.
 */
export function nextRunAfter(
  cron: ParsedCron,
  fromDate: Date,
  offsetMinutes: number,
): Date | null {
  const afterEpoch = Math.floor(fromDate.getTime() / 1000)
  if (!Number.isFinite(afterEpoch)) return null
  const start = Math.floor(afterEpoch / 60) * 60 + 60
  const shift = offsetMinutes * 60
  const limit = start + HORIZON_MINUTES * 60
  const localStart = start + shift
  const startDay = Math.floor(localStart / 86_400)

  for (let dayOffset = 0; dayOffset <= 367; dayOffset += 1) {
    const dayIndex = startDay + dayOffset
    const dayStartStamp = dayIndex * 86_400 - shift
    if (dayStartStamp >= limit) break
    const dayDate = new Date(dayIndex * 86_400 * 1000)
    const year = dayDate.getUTCFullYear()
    if (year > 9999) return null
    const month = dayDate.getUTCMonth() + 1
    if (!cron.months.includes(month)) continue
    const day = dayDate.getUTCDate()
    const weekday = dayDate.getUTCDay()
    const dom = cron.days.includes(day)
    const dow = cron.weekdays.includes(weekday)
    let dayMatches: boolean
    if (!cron.dayRestricted && !cron.weekdayRestricted) dayMatches = true
    else if (cron.dayRestricted && !cron.weekdayRestricted) dayMatches = dom
    else if (!cron.dayRestricted && cron.weekdayRestricted) dayMatches = dow
    else dayMatches = dom || dow
    if (!dayMatches) continue
    for (const hour of cron.hours) {
      for (const minute of cron.minutes) {
        const stamp = dayStartStamp + hour * 3_600 + minute * 60
        if (stamp < start) continue
        if (stamp >= limit) return null
        return new Date(stamp * 1000)
      }
    }
  }
  return null
}

/**
 * Next run for a cron expression, or `null` when invalid or with no match in
 * the next year (e.g. `0 0 31 2 *`). `offsetMinutes` is the schedule's UTC
 * offset, matching what the host saves and fires on.
 */
export function nextCronRun(
  cron: string,
  fromDate: Date,
  offsetMinutes: number,
): Date | null {
  const parsed = parseCron(cron)
  if (!parsed) return null
  return nextRunAfter(parsed, fromDate, offsetMinutes)
}

/** Localized numeric date and time for a preview such as `12/26 09:00`. */
export function formatNextRun(date: Date, language: string): string {
  const time = date.getTime()
  if (!Number.isFinite(time)) return ''
  return new Intl.DateTimeFormat(language, {
    month: 'numeric',
    day: 'numeric',
    hour: '2-digit',
    minute: '2-digit',
  }).format(date)
}
