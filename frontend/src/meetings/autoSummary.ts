// The handoff a meeting asked for when it ended.
//
// "生成纪要" is a promise made at the stop button, and the transcript that has to
// exist before it can be kept lands minutes later. The choice is therefore
// stored on the host, against the meeting, and whoever sees the transcript first
// keeps it: the recorder page while it is still open, or the meeting page if the
// reader went somewhere else in the meantime. Both call this, and the flag is
// cleared so a second visit does not send the turn again.

import { meetingInstallSkill, meetingPrepareChat, setSummaryRequested } from './client'
import { parkHandoff } from './handoff'

/** Ask the agent for the notes of a meeting that requested them.
 *
 *  `version` must be a published transcript version; anything else means the job
 *  has not landed yet and the caller should try again later. Returns whether the
 *  handoff was made, so a page can navigate.
 */
export async function keepSummaryPromise(
  meetingId: string,
  version: number,
  titleWasChosenByAgent: boolean,
): Promise<{ prompt: string } | null> {
  if (!meetingId || version <= 0) return null
  // The skill has to be installed before the prompt mentions it, or the turn
  // names something the agent cannot find.
  await meetingInstallSkill()
  const prepared = await meetingPrepareChat(meetingId, version)

  // A meeting the reader left unnamed gets its name from the notes: the prompt
  // says so, and the host adopts whatever the notes put in <title>.
  const prompt = titleWasChosenByAgent
    ? `${prepared.prompt}\n\n这场会议还没有名字。请根据内容给它起一个不超过 15 个字的名字，写在纪要第一行的 <title>…</title> 里。`
    : prepared.prompt

  parkHandoff({
    meetingId,
    title: prepared.title,
    version: prepared.version,
    path: prepared.path,
    prompt,
    // Sent without waiting for a second press: asking once at the stop button
    // was the consent.
    auto: true,
  })
  // One promise, one handoff: the next page must not send it again.
  await setSummaryRequested(meetingId, false).catch(() => {})
  return { prompt }
}
