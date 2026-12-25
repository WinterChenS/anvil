// Which process rows the reader has opened, and nothing else.
//
// The store holds ids and booleans only: no output, no arguments, no
// timestamps. It never reaches the chat store, the database, the event ledger
// or a prompt — opening a row is a local reading decision, and losing it on
// restart is the intended behaviour.
//
// Two things make it more than a set of booleans. First, every key carries the
// scope it was recorded in (`sessionId` at the call site), so two conversations
// open in the same window cannot share a row. Second, a group's key is its
// first member's `part.key`, so a group that is split by a failed call — or
// rejoined — changes key without changing what the reader was reading. The
// explicit choice is therefore also remembered per group membership, and a new
// key inherits the choice of the group any of its members last belonged to.

import { useMemo, useState } from 'react'

/** What the transcripts may ask about the reader's own disclosure state. */
export interface DisclosureApi {
  /** Whether a node is open: an explicit choice first, then the group any member
   *  was last explicitly opened or closed in, then the caller's default. */
  nodeOpen(key: string, memberKeys: readonly string[], fallback: boolean): boolean
  toggleNode(key: string, memberKeys: readonly string[], fallback: boolean): void
  /** The second layer: one part's own state, independent of its parent. */
  stepOpen(partKey: string): boolean
  toggleStep(partKey: string, fallback?: boolean): void
  /** Whether the reader has chosen this row's state explicitly. */
  hasChoice(key: string): boolean
  /** Drop a scope's own rows, e.g. a conversation that is no longer reachable. */
  forget(prefix: string): void
}

/** One explicit choice; `at` orders choices so a later one wins. */
interface Choice {
  open: boolean
  at: number
}

/** Separator that cannot appear in a `runId:seq` key or a scope. */
const SEP = '\u0000'

/**
 * The state container behind `useActivityDisclosure`, without React.
 *
 * Kept separate so the rules above can be checked on their own: this module has
 * no layout, no timers and no side effects, and the tests do not need a DOM.
 */
export function createDisclosure(scope: string): DisclosureApi {
  const choices = new Map<string, Choice>()
  /** The members a key had when the reader last opened or closed it. */
  const members = new Map<string, readonly string[]>()
  let clock = 0

  const name = (kind: 'node' | 'step', key: string) => `${scope}${SEP}${kind}${SEP}${key}`
  const nodeName = (key: string) => name('node', key)
  const stepName = (key: string) => name('step', key)
  const underPrefix = (entry: string, prefix: string) =>
    entry.startsWith(name('node', prefix)) || entry.startsWith(name('step', prefix))

  function explicitlyOpen(name: string, memberKeys: readonly string[]): boolean | null {
    const own = choices.get(name)
    if (own) return own.open
    // No choice under this key: a key changes when its first member is peeled
    // out (a failed call, a picture), so inherit from the group a surviving
    // member was last explicitly opened or closed in. The most recent such
    // choice wins; two groups merged into one cannot both be obeyed.
    let latest: Choice | null = null
    for (const [other, known] of members) {
      if (!known.some((member) => memberKeys.includes(member))) continue
      const choice = choices.get(other)
      if (!choice) continue
      if (!latest || choice.at > latest.at) latest = choice
    }
    return latest ? latest.open : null
  }

  return {
    nodeOpen(key, memberKeys, fallback) {
      return explicitlyOpen(nodeName(key), memberKeys) ?? fallback
    },
    toggleNode(key, memberKeys, fallback) {
      const next = !(explicitlyOpen(nodeName(key), memberKeys) ?? fallback)
      clock += 1
      choices.set(nodeName(key), { open: next, at: clock })
      // One entry per key, refreshed: the group is remembered by its members so
      // a later projection can recognise the same calls under a new key.
      members.set(nodeName(key), [...memberKeys])
    },
    stepOpen(partKey) {
      return choices.get(stepName(partKey))?.open ?? false
    },
    toggleStep(partKey, fallback = false) {
      const next = !(choices.get(stepName(partKey))?.open ?? fallback)
      clock += 1
      choices.set(stepName(partKey), { open: next, at: clock })
    },
    hasChoice(key) {
      return choices.has(nodeName(key)) || choices.has(stepName(key))
    },
    forget(prefix) {
      for (const known of [...choices.keys()]) {
        if (underPrefix(known, prefix)) choices.delete(known)
      }
      for (const [node, known] of [...members]) {
        const inside = (member: string) =>
          underPrefix(nodeName(member), prefix) || underPrefix(stepName(member), prefix)
        if (underPrefix(node, prefix) || known.some(inside)) members.delete(node)
      }
    },
  }
}

/**
 * The reader's disclosure state for one scope (a session id at the call site).
 *
 * Reads are answered from the store; the two toggles bump a version so React
 * draws the new state. A toggle writes its own key and the group's membership,
 * never a growing list of rendered values.
 */
export function useActivityDisclosure(scope: string): DisclosureApi {
  const [version, setVersion] = useState(0)
  const store = useMemo(() => createDisclosure(scope), [scope])
  // A toggle changes the identity of the returned API as well as bumping the
  // version. Memoized transcript rows compare their props shallowly, so a
  // stable API object would leave the row they just opened stuck closed.
  return useMemo<DisclosureApi>(
    () => ({
      nodeOpen: store.nodeOpen,
      stepOpen: store.stepOpen,
      hasChoice: store.hasChoice,
      toggleNode: (key, memberKeys, fallback) => {
        store.toggleNode(key, memberKeys, fallback)
        setVersion((value) => value + 1)
      },
      toggleStep: (partKey, fallback) => {
        store.toggleStep(partKey, fallback)
        setVersion((value) => value + 1)
      },
      forget: (prefix) => {
        store.forget(prefix)
        setVersion((value) => value + 1)
      },
    }),
    [store, version],
  )
}
