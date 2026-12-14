// The projection that decides what a turn's parts look like on screen.
//
// These tests pin the structure CHAT-ACT-02/03 will render: which parts share a
// row in each phase, which parts may never be folded into one, what a folded row
// is allowed to count, and the invariant that a projection flattens back into
// exactly the input — same order, same keys, same object references.

import { describe, expect, it } from 'vitest'
import type { LiveSubAgent, TurnPart } from '../../../chat/useChatSession'
import {
  countNode,
  countParts,
  flattenActivity,
  projectActivity,
  toolCategory,
  toolStatus,
  toolTarget,
  type ActivityPhase,
  type DisplayNode,
  type ProcessPart,
} from '../turnActivity'

const RUN = 'pi-1:r1'

const PHASES: readonly ActivityPhase[] = ['live', 'completed', 'aborted', 'failed', 'unverified']
const SETTLED: readonly ActivityPhase[] = ['completed', 'aborted', 'failed']

function thinking(seq: number, body = '检查本地构建配置'): TurnPart {
  return { kind: 'thinking', key: `${RUN}:${seq}`, text: body }
}

function call(
  seq: number,
  name: string,
  ok: boolean | null = true,
  extra: { args?: string; output?: string; images?: { data: string; mimeType: string }[] } = {},
): Extract<TurnPart, { kind: 'tool' }> {
  return {
    kind: 'tool',
    key: `${RUN}:${seq}`,
    tool: {
      id: `${RUN}:${seq}`,
      name,
      args: extra.args ?? '',
      ok,
      output: extra.output ?? '',
      ...(extra.images ? { images: extra.images } : {}),
    },
  }
}

function prose(seq: number, body: string): TurnPart {
  return { kind: 'text', key: `${RUN}:${seq}`, text: body }
}

function steer(seq: number, body = '顺便看一下安装包'): TurnPart {
  return { kind: 'steer', key: `${RUN}:steer:${seq}`, text: body }
}

function question(seq: number): TurnPart {
  return {
    kind: 'extension_ui',
    key: `${RUN}:ui:q${seq}`,
    request: {
      id: `q${seq}`,
      method: 'confirm',
      title: 'Deploy?',
      message: 'Deploy the build?',
      options: [],
      placeholder: '',
      prefill: '',
      notifyType: '',
      createdAt: '2026-12-14T00:00:00Z',
    },
    answer: null,
  }
}

function compaction(seq: number): TurnPart {
  return {
    kind: 'compaction',
    key: `${RUN}:comp:${seq}`,
    state: 'done',
    reason: 'threshold',
    tokensBefore: 120_000,
    tokensAfter: 40_000,
    error: '',
  }
}

function childAgent(): LiveSubAgent {
  return {
    id: 'child-1',
    name: 'scout',
    model: 'gpt-6-astra',
    task: 'count the files',
    status: 'completed',
    parentId: '',
    step: null,
    steps: [],
    result: 'four files',
    error: '',
    usage: null,
  }
}

function delegated(seq: number): TurnPart {
  return { kind: 'agent', key: `${RUN}:agent:${seq}`, agent: childAgent() }
}

function nodeKey(node: DisplayNode): string {
  return node.kind === 'original' ? node.part.key : node.key
}

function partOf(node: DisplayNode): TurnPart {
  if (node.kind !== 'original') throw new Error(`expected an original node, got ${node.kind}`)
  return node.part
}

function membersOf(node: DisplayNode): readonly ProcessPart[] {
  if (node.kind === 'original') throw new Error('an original node has no members')
  return node.members
}

function kinds(nodes: readonly DisplayNode[]): string[] {
  return nodes.map((node) => node.kind)
}

/** Reference equality, item by item — a deep match would hide a copied part. */
function expectSameParts(actual: readonly TurnPart[], expected: readonly TurnPart[]) {
  expect(actual).toHaveLength(expected.length)
  expected.forEach((part, index) => expect(actual[index]).toBe(part))
}

function deepFreeze<T>(value: T): T {
  if (value !== null && typeof value === 'object' && !Object.isFrozen(value)) {
    Object.freeze(value)
    for (const key of Object.keys(value)) {
      deepFreeze((value as Record<string, unknown>)[key])
    }
  }
  return value
}

/**
 * The turn from the design's worked example, still running: reasoning, two
 * reads, reasoning, three commands of which the last has not returned yet.
 */
function runningTurn(): TurnPart[] {
  return [
    thinking(1),
    call(2, 'read', true, { args: 'mt06-package.md' }),
    call(3, 'read', true, { args: 'mt06-package.md' }),
    thinking(4, '准备构建'),
    call(5, 'bash', true, { args: 'git status --short' }),
    call(6, 'bash', true, { args: 'npm run build' }),
    call(7, 'bash', null, { args: 'npm run package' }),
  ]
}

/** The same turn after the packaging command returned. */
function settledTurn(): TurnPart[] {
  return [...runningTurn().slice(0, 6), call(7, 'bash', true, { args: 'npm run package' })]
}

describe('live turns fold adjacent ordinary calls (A01)', () => {
  it('keeps four compact process rows and leaves reasoning as its own row', () => {
    const parts = [...runningTurn(), prose(8, '安装包已生成。')]
    const nodes = projectActivity(parts, 'live')

    expect(kinds(nodes)).toEqual(['original', 'batch', 'original', 'batch', 'original'])
    // Two reasoning rows plus two tool rows; the answer below them is prose.
    expect(nodes.filter((node) => node.kind === 'batch')).toHaveLength(2)

    expect(partOf(nodes[0])).toBe(parts[0])
    expectSameParts(membersOf(nodes[1]), [parts[1], parts[2]])
    expect(partOf(nodes[2])).toBe(parts[3])
    expectSameParts(membersOf(nodes[3]), [parts[4], parts[5], parts[6]])
    expect(partOf(nodes[4])).toBe(parts[7])

    // Five calls were made; the keys are the calls' own keys, not positions.
    expect(nodes.map(nodeKey)).toEqual([
      `${RUN}:1`,
      `${RUN}:2`,
      `${RUN}:4`,
      `${RUN}:5`,
      `${RUN}:8`,
    ])
    expect(countNode(nodes[1], 'live')).toMatchObject({ tools: 2, read: 2, ok: 2 })
    expect(countNode(nodes[3], 'live')).toMatchObject({ tools: 3, command: 3, ok: 2, pending: 1 })
  })

  it('folds the whole settled run into one summary above the answer', () => {
    const parts = [...settledTurn(), prose(8, '安装包已生成。')]
    const nodes = projectActivity(parts, 'completed')

    expect(kinds(nodes)).toEqual(['summary', 'original'])
    expectSameParts(membersOf(nodes[0]), parts.slice(0, 7))
    expect(partOf(nodes[1])).toBe(parts[7])
    expect(countNode(nodes[0], 'completed')).toMatchObject({
      thinking: 2,
      tools: 5,
      ok: 5,
      command: 3,
      read: 2,
    })
  })

  it('lifts a call that never returned out of the settled summary', () => {
    const parts = [...runningTurn(), prose(8, '安装包已生成。')]
    const nodes = projectActivity(parts, 'completed')

    expect(kinds(nodes)).toEqual(['summary', 'original', 'original'])
    expectSameParts(membersOf(nodes[0]), parts.slice(0, 6))
    expect(partOf(nodes[1])).toBe(parts[6])
    expect(partOf(nodes[2])).toBe(parts[7])
    expect(countNode(nodes[1], 'completed')).toMatchObject({ tools: 1, unknown: 1 })
  })
})

describe('tool rows count calls, not paths or shell lines', () => {
  it('keeps two reads of the same path as two calls in one live row', () => {
    const parts = [call(1, 'read', true, { args: 'mt06-package.md' }), call(2, 'read', true, { args: 'mt06-package.md' })]
    const nodes = projectActivity(parts, 'live')

    expect(kinds(nodes)).toEqual(['batch'])
    expectSameParts(membersOf(nodes[0]), parts)
    expect(nodes[0]).toMatchObject({ key: `${RUN}:1` })
    expect(countNode(nodes[0], 'live')).toMatchObject({ tools: 2, read: 2, ok: 2 })
    // Distinct identities: the same file twice is still two calls.
    expect(new Set(membersOf(nodes[0]).map((member) => member.key)).size).toBe(2)
  })

  it('counts a shell call once no matter what it does inside', () => {
    const parts = [
      call(1, 'bash', true, { args: 'git status --short\nnpm run build | tail -n 20 && echo done' }),
    ]
    expect(countParts(parts, 'live')).toMatchObject({ tools: 1, command: 1, other: 0 })
  })

  it('classifies by verified tool name and falls back to other', () => {
    expect(toolCategory('command')).toBe('command')
    expect(toolCategory('bash')).toBe('command')
    expect(toolCategory('read')).toBe('read')
    expect(toolCategory('grep')).toBe('search')
    expect(toolCategory('apply_patch')).toBe('edit')
    expect(toolCategory('write')).toBe('edit')
    // Not a listed name: guessed from neither a prefix nor the arguments.
    expect(toolCategory('read_file')).toBe('other')
    expect(toolCategory('mystery')).toBe('other')
    expect(toolCategory('')).toBe('other')
  })

  it('counts one category per call of a mixed row', () => {
    const parts = [
      call(1, 'bash', true),
      call(2, 'read', true),
      call(3, 'grep', true),
      call(4, 'edit', true),
      call(5, 'mystery', true),
    ]
    const nodes = projectActivity([...parts], 'completed')
    expect(kinds(nodes)).toEqual(['summary'])
    expect(countNode(nodes[0], 'completed')).toMatchObject({
      tools: 5,
      command: 1,
      read: 1,
      search: 1,
      edit: 1,
      other: 1,
    })
  })
})

describe('tool states follow the turn, not the row', () => {
  it('reads an unresolved call as pending only while the turn is live', () => {
    expect(toolStatus({ ok: true }, 'live')).toBe('ok')
    expect(toolStatus({ ok: false }, 'completed')).toBe('failed')
    expect(toolStatus({ ok: null }, 'live')).toBe('pending')
    for (const phase of ['completed', 'aborted', 'failed', 'unverified'] as const) {
      expect(toolStatus({ ok: null }, phase)).toBe('unknown')
    }
  })

  it('keeps an unresolved call inside the live row and lifts it once settled', () => {
    const parts = [call(1, 'read', true), call(2, 'read', true), call(3, 'bash', null), call(4, 'grep', true)]

    const live = projectActivity(parts, 'live')
    expect(kinds(live)).toEqual(['batch'])
    expect(countNode(live[0], 'live')).toMatchObject({ tools: 4, pending: 1, unknown: 0 })

    const settled = projectActivity(parts, 'completed')
    expect(kinds(settled)).toEqual(['summary', 'original', 'summary'])
    expect(partOf(settled[1])).toBe(parts[2])
    expect(countNode(settled[1], 'completed')).toMatchObject({ tools: 1, pending: 0, unknown: 1 })
    expect(countNode(settled[0], 'completed')).toMatchObject({ tools: 2, ok: 2 })
    expect(countNode(settled[2], 'completed')).toMatchObject({ tools: 1, ok: 1 })
  })
})

describe('the target a step row shows', () => {
  const target = (args: string) => toolTarget(call(1, 'read', true, { args }).tool)

  it('names a file by its last segment, whatever separator it uses', () => {
    expect(target('{"path":"mt06-package.md"}')).toBe('mt06-package.md')
    expect(target('{"path":"D:/project/anvil-wt/live-wt-01/frontend/mt06-package.md"}')).toBe(
      'mt06-package.md',
    )
    expect(
      target(String.raw`{"file_path":"C:\\Users\\Administrator\\.pi\\skills\\code-review\\SKILL.md"}`),
    ).toBe('SKILL.md')
    expect(target('{"filePath":"src/pages/chat/ChatPage.tsx"}')).toBe('ChatPage.tsx')
    // A trailing separator still names the directory, not an empty segment.
    expect(target('{"target":"D:/project/anvil-wt/chat-wt-a/frontend/"}')).toBe('frontend')
  })

  it('prefers the path over a field that merely happens to come first', () => {
    expect(target('{"label":"the package","path":"docs/mt06-package.md"}')).toBe(
      'mt06-package.md',
    )
  })

  it('shows the first line of a command and cuts it to one row', () => {
    expect(target('{"command":"git status --short\\nnpm run build"}')).toBe('git status --short')
    // A plain command line is its own target; the row never holds a second line.
    expect(target('npm run package\n--locked')).toBe('npm run package')

    const long = target(`{"command":"${'a'.repeat(200)}"}`)
    expect(long).toHaveLength(80)
    expect(long).not.toContain('\n')
  })

  it('falls back to the first readable field', () => {
    expect(target('{"query":"TODO in threadScroll"}')).toBe('TODO in threadScroll')
    expect(target('{"dryRun":true,"lines":40}')).toBe('40')
  })

  it('says nothing rather than dumping what it cannot read', () => {
    expect(target('')).toBe('')
    expect(target('{}')).toBe('')
    expect(target('{"path":""}')).toBe('')
    // Half an object, or an array, is not a target: the caller shows the tool.
    expect(target('{"path":"D:/private/notes.md"')).toBe('')
    expect(target('[1,2,3]')).toBe('')
  })
})

describe('boundaries are never folded into a neighbour', () => {
  const boundaries: readonly (readonly [string, TurnPart])[] = [
    ['text', prose(20, '先检查文件。')],
    ['steer', steer(20)],
    ['extension_ui', question(20)],
    ['compaction', compaction(20)],
    ['agent', delegated(20)],
  ]

  it.each(boundaries)('keeps %s in place and regroups on both sides', (_name, boundary) => {
    const parts = [call(1, 'read'), thinking(2), boundary, call(3, 'grep'), call(4, 'grep')]

    const live = projectActivity(parts, 'live')
    expect(kinds(live)).toEqual(['batch', 'original', 'original', 'batch'])
    expectSameParts(membersOf(live[0]), [parts[0]])
    expect(partOf(live[1])).toBe(parts[1])
    expect(partOf(live[2])).toBe(boundary)
    expectSameParts(membersOf(live[3]), [parts[3], parts[4]])

    for (const phase of SETTLED) {
      const nodes = projectActivity(parts, phase)
      expect(kinds(nodes)).toEqual(['summary', 'original', 'summary'])
      expectSameParts(membersOf(nodes[0]), [parts[0], parts[1]])
      expect(partOf(nodes[1])).toBe(boundary)
      expectSameParts(membersOf(nodes[2]), [parts[3], parts[4]])
    }
  })

  it('keeps two groups apart when prose sits between them', () => {
    const parts = [call(1, 'read'), call(2, 'read'), prose(3, '再看一眼构建。'), call(4, 'bash')]
    const nodes = projectActivity(parts, 'live')

    expect(kinds(nodes)).toEqual(['batch', 'original', 'batch'])
    expectSameParts(membersOf(nodes[0]), [parts[0], parts[1]])
    expect(partOf(nodes[1])).toBe(parts[2])
    expectSameParts(membersOf(nodes[2]), [parts[3]])
  })
})

describe('calls that must stay visible on their own', () => {
  const visible: readonly (readonly [string, Extract<TurnPart, { kind: 'tool' }>])[] = [
    ['a failed call', call(20, 'bash', false, { output: 'exit 1' })],
    ['a call with image output', call(20, 'bash', true, { images: [{ data: 'AAAA', mimeType: 'image/png' }] })],
  ]

  it.each(visible)('keeps %s as its own row in every phase', (_name, boundary) => {
    const parts = [call(1, 'read'), call(2, 'read'), boundary, call(3, 'grep')]

    for (const phase of ['live', ...SETTLED] as const) {
      const nodes = projectActivity(parts, phase)
      expect(kinds(nodes)).toEqual([phase === 'live' ? 'batch' : 'summary', 'original', phase === 'live' ? 'batch' : 'summary'])
      expect(partOf(nodes[1])).toBe(boundary)
      expectSameParts(membersOf(nodes[0]), [parts[0], parts[1]])
      expectSameParts(membersOf(nodes[2]), [parts[3]])
    }

    expect(countNode(projectActivity(parts, 'completed')[1], 'completed')).toMatchObject({ tools: 1 })
  })

  it('does not count a peeled-out call inside its neighbours', () => {
    const parts = [call(1, 'read'), call(2, 'bash', false)]
    const nodes = projectActivity(parts, 'completed')

    expect(kinds(nodes)).toEqual(['summary', 'original'])
    expect(countNode(nodes[0], 'completed')).toMatchObject({ tools: 1, read: 1, command: 0, failed: 0 })
    expect(countNode(nodes[1], 'completed')).toMatchObject({ tools: 1, command: 1, ok: 0, failed: 1 })
  })
})

describe('unverified turns are handed back untouched', () => {
  it('returns every part as its own row in order', () => {
    const parts = [...runningTurn(), prose(8, '安装包已生成。')]
    const nodes = projectActivity(parts, 'unverified')

    expect(kinds(nodes)).toEqual(parts.map(() => 'original'))
    expectSameParts(nodes.map(partOf), parts)
    expect(nodes.map(nodeKey)).toEqual(parts.map((part) => part.key))
  })
})

describe('no empty rows, no dropped parts', () => {
  it('projects an empty turn to nothing in every phase', () => {
    for (const phase of PHASES) expect(projectActivity([], phase)).toEqual([])
  })

  it('leaves prose alone', () => {
    const parts = [prose(1, '只有正文。')]
    for (const phase of PHASES) {
      const nodes = projectActivity(parts, phase)
      expect(kinds(nodes)).toEqual(['original'])
      expect(partOf(nodes[0])).toBe(parts[0])
    }
  })

  it('does not invent an empty summary for reasoning', () => {
    const parts = [thinking(1)]
    expect(kinds(projectActivity(parts, 'live'))).toEqual(['original'])
    expect(kinds(projectActivity(parts, 'completed'))).toEqual(['summary'])
    expect(kinds(projectActivity(parts, 'unverified'))).toEqual(['original'])
    for (const phase of PHASES) {
      for (const node of projectActivity(parts, phase)) {
        if (node.kind !== 'original') expect(node.members.length).toBeGreaterThan(0)
      }
    }
  })
})

describe('projection invariants across every fixture and phase', () => {
  const fixtures: readonly (readonly [string, TurnPart[]])[] = [
    ['the running turn', runningTurn()],
    ['the settled turn', settledTurn()],
    ['two reads of one path', [call(1, 'read'), call(2, 'read')]],
    ['prose between groups', [call(1, 'read'), prose(2, '中间'), call(3, 'bash')]],
    ['a steer', [thinking(1), steer(2), call(3, 'read')]],
    ['an extension question', [thinking(1), question(2), call(3, 'read')]],
    ['a compaction', [thinking(1), compaction(2), call(3, 'read')]],
    ['a delegated agent', [thinking(1), delegated(2), call(3, 'read')]],
    ['mixed tool states', [
      call(1, 'read', true),
      call(2, 'bash', false),
      call(3, 'grep', null),
      call(4, 'edit', true, { images: [{ data: 'AAAA', mimeType: 'image/png' }] }),
    ]],
    ['only prose', [prose(1, '只有正文。')]],
    ['only reasoning', [thinking(1)]],
    ['an empty turn', []],
  ]

  it.each(fixtures)('reconstructs %s exactly in every phase', (_name, fixture) => {
    const parts = deepFreeze(fixture.map((part) => part))
    const fingerprint = JSON.stringify(parts)

    for (const phase of PHASES) {
      const nodes = projectActivity(parts, phase)

      // Same order, same keys, same objects: the projection only points at parts.
      expectSameParts(flattenActivity(nodes), parts)
      expect(new Set(nodes.map(nodeKey)).size).toBe(nodes.length)
      // Every part sits in exactly one node.
      expect(flattenActivity(nodes)).toHaveLength(parts.length)

      // Re-rendering the same input is idempotent: same structure, same numbers.
      const again = projectActivity(parts, phase)
      expect(again.map(nodeKey)).toEqual(nodes.map(nodeKey))
      expect(again.map((node) => countNode(node, phase))).toEqual(
        nodes.map((node) => countNode(node, phase)),
      )

      // Counting stays inside a node: the parts are never double counted.
      const tools = nodes.reduce((total, node) => total + countNode(node, phase).tools, 0)
      expect(tools).toBe(parts.filter((part) => part.kind === 'tool').length)
    }

    // A frozen input neither throws nor changes.
    expect(JSON.stringify(parts)).toBe(fingerprint)
  })
})
