// Token counts as a person reads them: progressive k / m / b suffixes.
//
// One formatter for observability, the workbench, the chat rail and per-turn
// usage, so the same count cannot read "1,200" on one screen and "1.2M" on
// another. Values stay exact enough to compare at a glance — one decimal,
// trailing zero dropped — and the suffix changes as the number grows.

export function formatTokenAmount(value: number, language = 'en-US'): string {
  if (!Number.isFinite(value) || value <= 0) return '0'
  const units: Array<{ size: number; suffix: string }> = [
    { size: 1_000_000_000, suffix: 'b' },
    { size: 1_000_000, suffix: 'm' },
    { size: 1_000, suffix: 'k' },
  ]
  for (let index = 0; index < units.length; index += 1) {
    const unit = units[index]
    if (value < unit.size) continue
    const scaled = value / unit.size
    const rounded = Math.round(scaled * 10) / 10
    // 999_950_000 must read 1b, not 1000m: after rounding, promote one unit.
    if (rounded >= 1000 && index > 0) {
      const next = units[index - 1]
      const promoted = Math.round((value / next.size) * 10) / 10
      return `${trim(promoted, language)}${next.suffix}`
    }
    return `${trim(rounded, language)}${unit.suffix}`
  }
  return new Intl.NumberFormat(language, { maximumFractionDigits: 0 }).format(Math.round(value))
}

function trim(value: number, language: string): string {
  return new Intl.NumberFormat(language, {
    maximumFractionDigits: 1,
    useGrouping: false,
  }).format(value)
}
