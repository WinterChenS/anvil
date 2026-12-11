// A one-shot handoff from a meeting to a conversation draft.
//
// The meeting page cannot write into the composer: the conversation lives on
// another route and may already hold a draft. It therefore parks the prepared
// snapshot here, and the chat page collects it exactly once — `take` clears the
// slot, so a reload or a second visit inserts nothing.
//
// Nothing in this module talks to the host. The chat page is the only place
// that can put a draft in front of a session, and it never sends one.

/** The skill the host installs under the runtime's skill root. */
export const MEETING_HANDOFF_SKILL = 'anvil-meeting-notes'

export interface MeetingHandoff {
  meetingId: string
  title: string
  version: number
  /** Absolute path of the snapshot the host wrote. */
  path: string
  /** Skill the prompt asks the agent to follow. */
  skill: string
  prompt: string
  /**
   * Send the turn without waiting for a second press.
   *
   * Set when the user asked, at the end of the meeting, for the notes to be
   * made automatically: pressing "generate" once already is the consent the
   * composer would otherwise be asking for.
   */
  auto?: boolean
}

let pending: MeetingHandoff | null = null

/** Park a handoff for the chat page to collect. */
export function setPendingHandoff(handoff: MeetingHandoff): void {
  pending = handoff
}

/** Read the parked handoff, clearing it: a second call returns `null`. */
export function takePendingHandoff(): MeetingHandoff | null {
  const handoff = pending
  pending = null
  return handoff
}

/**
 * Park a handoff and hand the chat page the flag that collects it.
 *
 * One place for the three things that must agree: the store, the skill name in
 * the prompt, and the query flag the chat page watches.
 */
export function parkHandoff(input: {
  meetingId: string
  title: string
  version: number
  path: string
  /** The host's own opening message; it is the one the Skill was written for. */
  prompt: string
  auto?: boolean
}): void {
  setPendingHandoff({
    meetingId: input.meetingId,
    title: input.title,
    version: input.version,
    path: input.path,
    skill: MEETING_HANDOFF_SKILL,
    prompt: input.prompt,
    auto: input.auto,
  })
}

/** A file reference the composer can show as a chip. */
export interface HandoffAttachment {
  id: string
  name: string
  kind: 'file'
  path: string
}

export type HandoffDraft =
  | { apply: true; text: string; attachment: HandoffAttachment }
  | { apply: false }

/**
 * What a handoff puts in the composer, if anything.
 *
 * A draft the reader already wrote wins: replacing it would throw their text
 * away, and appending the meeting prompt to it would produce a message they
 * never wrote. The caller tells them the outline is ready instead, and the
 * handoff is finished — it must not linger and overwrite the draft later.
 */
export function handoffDraft(
  handoff: MeetingHandoff,
  current: { text: string; attachments: readonly unknown[] },
): HandoffDraft {
  if (current.text.trim() !== '' || current.attachments.length > 0) return { apply: false }
  return {
    apply: true,
    // The skill is mentioned inline so the turn carries it through the
    // composer's existing `@name` parsing.
    text: `${handoff.prompt}\n\n@${handoff.skill}`,
    attachment: {
      id: `picked:${handoff.path}`,
      name: `${handoff.title}.md`,
      kind: 'file',
      path: handoff.path,
    },
  }
}
