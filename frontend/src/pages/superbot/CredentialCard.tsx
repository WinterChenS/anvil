// Login credential request card rendered inside a task bubble. The card only
// shows the host-derived site and a button that opens the trusted modal; it
// never holds, displays or logs a credential value.

import Icon from '../../shell/Icon'
import type { MessageKey } from '../../i18n/catalogue'
import type { SuperbotCredentialAttachment } from './client'

type Translate = (key: MessageKey, params?: Record<string, string | number>) => string

export interface CredentialCardProps {
  taskId: string
  index: number
  attachment: SuperbotCredentialAttachment
  resolved: boolean
  onOpen: (attachment: SuperbotCredentialAttachment) => void
  t: Translate
}

export default function CredentialCard({
  taskId,
  index,
  attachment,
  resolved,
  onOpen,
  t,
}: CredentialCardProps) {
  const site = attachment.displaySite ?? attachment.site
  return (
    <article
      className={`sb-attach sb-attach-credential${resolved ? ' is-resolved' : ''}`}
      data-kind="credential_request"
      data-testid={`superbot-attachment-credential-${taskId}-${index}`}
      data-request-id={attachment.requestId}
      data-resolved={resolved ? 'true' : 'false'}
    >
      <header className="sb-attach-credential-head">
        <span className="sb-attach-credential-icon" aria-hidden="true">
          <Icon name="shield" size={19} />
        </span>
        <div className="sb-attach-credential-copy">
          <span className="sb-attach-credential-label">
            {attachment.title ?? t('superbot.attachment.credential.title')}
          </span>
          <h4>{t('superbot.attachment.credential.subtitle', { site })}</h4>
        </div>
      </header>
      <button
        type="button"
        className="sb-btn sb-btn-primary sb-attach-credential-add"
        data-testid={`superbot-attachment-credential-add-${taskId}-${index}`}
        disabled={resolved}
        aria-label={
          resolved
            ? t('superbot.attachment.credential.saved')
            : t('superbot.attachment.credential.add')
        }
        onClick={() => onOpen(attachment)}
      >
        {resolved ? (
          <>
            <Icon name="check" size={13} />
            <span>{t('superbot.attachment.credential.saved')}</span>
          </>
        ) : (
          <span>{attachment.actionLabel ?? t('superbot.attachment.credential.add')}</span>
        )}
      </button>
    </article>
  )
}
