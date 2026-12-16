/**
 * Time is read in the reader's own zone.
 *
 * Messages are stored as UTC instants. The app deliberately has no time-zone
 * setting: a person reading their own transcript means the clock on their own
 * machine, and asking them to configure a second clock is only a way to get it
 * wrong. `Date` does that conversion, so only the formatting lives here.
 */

/** Clock time as the reader's machine shows it: "14:05". */
export function chatClock(iso: string | undefined): string {
  if (!iso) return ''
  const at = new Date(iso)
  if (Number.isNaN(at.getTime())) return ''
  return at.toLocaleTimeString(undefined, { hour: '2-digit', minute: '2-digit' })
}

/** Full stamp for a tooltip: date plus clock, still in the local zone. */
export function chatStamp(iso: string | undefined): string {
  if (!iso) return ''
  const at = new Date(iso)
  if (Number.isNaN(at.getTime())) return ''
  return at.toLocaleString(undefined, {
    year: 'numeric',
    month: 'short',
    day: 'numeric',
    hour: '2-digit',
    minute: '2-digit',
  })
}

/**
 * A waited interval for the live turn: seconds, then minutes and seconds, then
 * hours and minutes.
 *
 * A long turn used to read "已等待 3721 秒"; once the number crosses a minute it
 * is easier to read as `1m 2s`, and past an hour the seconds are noise.
 */
export function formatElapsed(seconds: number): string {
  const total = Math.max(0, Math.floor(seconds))
  if (total < 60) return `${total}s`
  const minutes = Math.floor(total / 60)
  if (minutes < 60) return `${minutes}m ${total % 60}s`
  return `${Math.floor(minutes / 60)}h ${minutes % 60}m`
}
