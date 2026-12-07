// How hard a runtime should think, in one place.
//
// A thinking level is not product prose: it is pi's own `--thinking` flag, so
// the picker shows the value verbatim. Translation is exactly what makes a
// control disagree with the command it produces — 「思考 · 高」 on screen while
// the process is told `--thinking high` is the one thing the picker exists to
// let you check. The composer and the bot editor therefore share this list, and
// both print English.

export const THINKING_LEVELS = [
  'off',
  'minimal',
  'low',
  'medium',
  'high',
  'xhigh',
  'max',
] as const

export type ThinkingLevel = (typeof THINKING_LEVELS)[number]

export const THINKING_LABELS: Record<ThinkingLevel, string> = {
  off: 'Off',
  minimal: 'Minimal',
  low: 'Low',
  medium: 'Medium',
  high: 'High',
  xhigh: 'Extra high',
  max: 'Max',
}

/** Whether a stored string is still a level pi accepts. */
export function isThinkingLevel(value: string): value is ThinkingLevel {
  return (THINKING_LEVELS as readonly string[]).includes(value)
}
