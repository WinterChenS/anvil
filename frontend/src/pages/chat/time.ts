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
