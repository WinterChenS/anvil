import type { MessageKey } from '../../i18n/catalogue'

/** Placeholder titles written by older builds or another UI language. */
const LEGACY_UNTITLED = new Set(['未命名', '未命名会议', 'Untitled', 'Untitled meeting'])

/** Whether a stored title means "the user did not name this meeting". */
export function isUntitledMeetingTitle(title: string | null | undefined): boolean {
  const trimmed = (title ?? '').trim()
  return trimmed === '' || LEGACY_UNTITLED.has(trimmed)
}

/** The title a reader sees: real names unchanged, unnamed meetings localized. */
export function meetingDisplayTitle(
  title: string | null | undefined,
  t: (key: MessageKey) => string,
): string {
  return isUntitledMeetingTitle(title) ? t('meetings.untitled') : (title ?? '').trim()
}
