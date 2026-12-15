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

/**
 * The levels one model may be offered, in pi's own order.
 *
 * What a model accepts is its own declaration, synced into the catalog. An
 * empty list is "nothing was declared" — every catalog written before models
 * carried this says that — so it keeps the whole ladder instead of offering a
 * single useless `off`. Unknown strings are dropped rather than shown: the
 * value goes to `--thinking`, and pi would reject it.
 */
export function supportedThinkingLevels(levels?: readonly string[]): readonly ThinkingLevel[] {
  const declared = (levels ?? []).filter(isThinkingLevel)
  if (declared.length === 0) return THINKING_LEVELS
  return THINKING_LEVELS.filter((level) => declared.includes(level))
}

/**
 * The nearest level a model accepts, following pi's `clampThinkingLevel`.
 *
 * Walks up the ladder first and only then down: someone who chose `max` on a
 * model that stops at `high` asked for the most effort, so `high` is the
 * honest answer, not `off`.
 */
export function clampThinkingLevel(
  requested: ThinkingLevel,
  levels: readonly ThinkingLevel[],
): ThinkingLevel {
  if (levels.includes(requested)) return requested
  const start = THINKING_LEVELS.indexOf(requested)
  for (let index = start; index < THINKING_LEVELS.length; index += 1) {
    if (levels.includes(THINKING_LEVELS[index])) return THINKING_LEVELS[index]
  }
  for (let index = start - 1; index >= 0; index -= 1) {
    if (levels.includes(THINKING_LEVELS[index])) return THINKING_LEVELS[index]
  }
  return levels[0] ?? 'off'
}
