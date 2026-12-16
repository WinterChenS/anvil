// The stop button on every surface asks the same question.
//
// The record page has its own dialog because it also collects a name. The
// floating dock and the meeting detail page only need the decision that keeps
// the automatic-notes promise: stop and keep the audio, or stop and let the
// host hand the finished transcript to the notes agent. Without this, stopping
// from either of those surfaces silently skipped the notes.

import { useI18n } from '../../i18n/LanguageProvider'

export default function StopMeetingDialog({
  open,
  busy,
  onCancel,
  onStop,
}: {
  open: boolean
  busy: boolean
  onCancel: () => void
  onStop: (summary: boolean) => void
}) {
  const { t } = useI18n()
  if (!open) return null
  return (
    <div className="mtg-backdrop">
      <div
        className="mtg-dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby="mtg-stop-title"
        aria-describedby="mtg-stop-body"
      >
        <h2 id="mtg-stop-title" className="mtg-dialog-head">
          {t('meetings.summary.title')}
        </h2>
        <p id="mtg-stop-body" className="mtg-dialog-body">
          {t('meetings.summary.body')}
        </p>
        <div className="mtg-dialog-actions">
          <button type="button" className="mtg-btn" onClick={onCancel} disabled={busy}>
            {t('meetings.cancel')}
          </button>
          <button type="button" className="mtg-btn" onClick={() => onStop(false)} disabled={busy}>
            {t('meetings.summary.skip')}
          </button>
          <button
            type="button"
            className="mtg-btn mtg-btn-primary"
            onClick={() => onStop(true)}
            disabled={busy}
          >
            {t('meetings.summary.confirm')}
          </button>
        </div>
      </div>
    </div>
  )
}
