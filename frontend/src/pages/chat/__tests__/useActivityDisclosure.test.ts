// The reader's own disclosure state, checked without a DOM.
//
// The store has three jobs the transcript depends on: a choice made by hand
// must outrank any default, a group that changes key when its first member is
// peeled out must keep the state the reader gave it, and a scope must never
// leak into another scope. None of that is visible from the rendered tree, so
// it is pinned here directly.

import { describe, expect, it } from 'vitest'
import { createDisclosure } from '../useActivityDisclosure'

const SESSION = 'pi-1:r1'

describe('an explicit choice outranks the default', () => {
  it('answers the caller default until the reader touches the row', () => {
    const store = createDisclosure(SESSION)
    expect(store.nodeOpen('pi-1:r1:1', ['pi-1:r1:1'], false)).toBe(false)
    expect(store.nodeOpen('pi-1:r1:1', ['pi-1:r1:1'], true)).toBe(true)
    expect(store.hasChoice('pi-1:r1:1')).toBe(false)

    store.toggleNode('pi-1:r1:1', ['pi-1:r1:1'], false)
    expect(store.nodeOpen('pi-1:r1:1', ['pi-1:r1:1'], false)).toBe(true)
    expect(store.hasChoice('pi-1:r1:1')).toBe(true)

    store.toggleNode('pi-1:r1:1', ['pi-1:r1:1'], false)
    expect(store.nodeOpen('pi-1:r1:1', ['pi-1:r1:1'], true)).toBe(false)
  })

  it('toggles the second layer on its own key, with its own fallback', () => {
    const store = createDisclosure(SESSION)
    expect(store.stepOpen('pi-1:r1:2')).toBe(false)
    store.toggleStep('pi-1:r1:2', true)
    // The fallback is only the starting point; the stored choice wins after it.
    expect(store.stepOpen('pi-1:r1:2')).toBe(false)
    store.toggleStep('pi-1:r1:2')
    expect(store.stepOpen('pi-1:r1:2')).toBe(true)
    // A step's state is not a node's: the two layers never read each other.
    expect(store.hasChoice('pi-1:r1:2')).toBe(true)
    expect(store.nodeOpen('pi-1:r1:3', ['pi-1:r1:3'], false)).toBe(false)
  })
})

describe('a group keeps its state when its key changes', () => {
  it('inherits the choice through the members left in the new key', () => {
    const store = createDisclosure(SESSION)
    const members = ['pi-1:r1:1', 'pi-1:r1:2', 'pi-1:r1:3']
    store.toggleNode('pi-1:r1:1', members, false)
    expect(store.nodeOpen('pi-1:r1:1', members, false)).toBe(true)

    // The first call failed and peeled out: the surviving group starts at :2.
    const survivors = ['pi-1:r1:2', 'pi-1:r1:3']
    expect(store.hasChoice('pi-1:r1:2')).toBe(false)
    expect(store.nodeOpen('pi-1:r1:2', survivors, false)).toBe(true)

    // The same holds for a group the reader had closed by hand.
    store.toggleNode('pi-1:r1:1', members, false)
    expect(store.nodeOpen('pi-1:r1:2', survivors, true)).toBe(false)
  })

  it('does not inherit from a group the reader never touched', () => {
    const store = createDisclosure(SESSION)
    expect(store.nodeOpen('pi-1:r1:2', ['pi-1:r1:2', 'pi-1:r1:3'], true)).toBe(true)
    expect(store.nodeOpen('pi-1:r1:9', ['pi-1:r1:9'], false)).toBe(false)
  })

  it('keeps the open steps of a group that was closed by hand', () => {
    const store = createDisclosure(SESSION)
    const members = ['pi-1:r1:1', 'pi-1:r1:2']
    store.toggleNode('pi-1:r1:1', members, false)
    store.toggleStep('pi-1:r1:2')
    store.toggleNode('pi-1:r1:1', members, false)

    expect(store.nodeOpen('pi-1:r1:1', members, true)).toBe(false)
    // Reopening the parent restores the call the reader had already opened.
    expect(store.stepOpen('pi-1:r1:2')).toBe(true)
  })
})

describe('scopes do not leak', () => {
  it('keeps two sessions apart even when they share a part key', () => {
    const first = createDisclosure('pi-a')
    const second = createDisclosure('pi-b')
    first.toggleNode('pi-a:r1:1', ['pi-a:r1:1'], false)
    first.toggleStep('pi-a:r1:1')

    expect(first.nodeOpen('pi-a:r1:1', ['pi-a:r1:1'], false)).toBe(true)
    expect(second.nodeOpen('pi-a:r1:1', ['pi-a:r1:1'], false)).toBe(false)
    expect(second.stepOpen('pi-a:r1:1')).toBe(false)
    expect(second.hasChoice('pi-a:r1:1')).toBe(false)
  })

  it('forgets only the keys under the given prefix', () => {
    const store = createDisclosure(SESSION)
    store.toggleNode('pi-1:r1:1', ['pi-1:r1:1', 'pi-1:r1:2'], false)
    store.toggleStep('pi-1:r1:1')
    store.toggleNode('pi-1:r2:1', ['pi-1:r2:1'], false)
    store.toggleStep('pi-1:r2:1')

    store.forget('pi-1:r1')

    expect(store.hasChoice('pi-1:r1:1')).toBe(false)
    expect(store.stepOpen('pi-1:r1:1')).toBe(false)
    // The other turn, and its membership, survive.
    expect(store.nodeOpen('pi-1:r2:1', ['pi-1:r2:1'], false)).toBe(true)
    expect(store.stepOpen('pi-1:r2:1')).toBe(true)
    // Nothing inherits from the forgotten group any more.
    expect(store.nodeOpen('pi-1:r1:2', ['pi-1:r1:2'], false)).toBe(false)
  })
})
