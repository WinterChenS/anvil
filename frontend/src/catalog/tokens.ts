// Token counts as a person reads them.
//
// Two pages print the same window: the models page (what a model is declared to
// run under) and the bot page (what the bound model gives the conversation). One
// formatter, so 「1M」 on one page cannot mean 「1024k」 on the other.

/** `200000` reads as `200k`; a table full of long numbers does not. */
export function formatTokens(value: number): string {
  if (value >= 1_000_000) {
    const millions = value / 1_000_000
    return `${Number.isInteger(millions) ? millions : millions.toFixed(1)}M`
  }
  if (value >= 1_000) {
    const thousands = value / 1_000
    return `${Number.isInteger(thousands) ? thousands : thousands.toFixed(1)}k`
  }
  return String(value)
}
