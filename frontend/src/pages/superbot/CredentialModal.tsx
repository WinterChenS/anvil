// Dynamic login credential modal. Fields come only from the host credential
// request schema; submitted values go straight to `superbot_submit_credential`
// and are never stored in component state beyond the open form, logged or
// echoed by the host response. Unchecked "save" disables submission instead of
// pretending to autofill or store anything.

import { useEffect, useRef, useState, type FormEvent, type KeyboardEvent as ReactKeyboardEvent } from 'react'
import { useI18n } from '../../i18n/LanguageProvider'
import Icon from '../../shell/Icon'
import {
  describeSuperbotError,
  submitSuperbotCredential,
  type SuperbotCredentialAttachment,
  type SuperbotCredentialField,
  type SuperbotCredentialResult,
} from './client'

function inputTypeFor(field: SuperbotCredentialField, revealed: boolean): string {
  if (field.secret) return revealed ? 'text' : 'password'
  if (field.type === 'email') return 'email'
  if (field.type === 'tel') return 'tel'
  return 'text'
}

function inputModeFor(field: SuperbotCredentialField): 'numeric' | 'tel' | 'email' | undefined {
  if (field.type === 'otp' || field.type === 'code') return 'numeric'
  if (field.type === 'tel') return 'tel'
  if (field.type === 'email') return 'email'
  return undefined
}

export interface CredentialModalProps {
  attachment: SuperbotCredentialAttachment
  onCancel: () => void
  onSaved: (result: SuperbotCredentialResult) => void
}

export default function CredentialModal({ attachment, onCancel, onSaved }: CredentialModalProps) {
  const { t } = useI18n()
  const [values, setValues] = useState<Record<string, string>>(() =>
    Object.fromEntries(attachment.fields.map((field) => [field.key, ''])),
  )
  const [revealed, setRevealed] = useState<Record<string, boolean>>({})
  const [save, setSave] = useState(true)
  const [fieldErrors, setFieldErrors] = useState<Record<string, string>>({})
  const [submitError, setSubmitError] = useState<string | null>(null)
  const [submitting, setSubmitting] = useState(false)
  const dialogRef = useRef<HTMLFormElement>(null)
  const inputRefs = useRef<Record<string, HTMLInputElement | null>>({})
  const previousFocusRef = useRef<Element | null>(null)
  const aliveRef = useRef(true)

  // Focus the first field on open, trap Tab inside the dialog and restore the
  // trigger focus when the modal closes (cancel, Escape or outside click).
  useEffect(() => {
    aliveRef.current = true
    previousFocusRef.current = document.activeElement
    const firstKey = attachment.fields[0]?.key
    const target =
      (firstKey ? inputRefs.current[firstKey] : null) ??
      dialogRef.current?.querySelector<HTMLElement>('button:not([disabled])')
    target?.focus()
    return () => {
      aliveRef.current = false
      const previous = previousFocusRef.current
      if (previous instanceof HTMLElement && previous.isConnected) previous.focus()
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.preventDefault()
        event.stopPropagation()
        onCancel()
        return
      }
      if (event.key !== 'Tab') return
      const dialog = dialogRef.current
      if (!dialog) return
      const focusable = Array.from(
        dialog.querySelectorAll<HTMLElement>(
          'button:not([disabled]), input:not([disabled]):not([type="checkbox"]), input[type="checkbox"]:not([disabled])',
        ),
      )
      if (focusable.length === 0) return
      const first = focusable[0]
      const last = focusable[focusable.length - 1]
      const active = document.activeElement
      if (event.shiftKey) {
        if (active === first || !dialog.contains(active)) {
          event.preventDefault()
          last.focus()
        }
      } else if (active === last) {
        event.preventDefault()
        first.focus()
      }
    }
    document.addEventListener('keydown', onKeyDown, true)
    return () => document.removeEventListener('keydown', onKeyDown, true)
  }, [onCancel])

  const site = attachment.displaySite ?? attachment.site

  const clearFieldError = (key: string) => {
    setFieldErrors((current) => {
      if (!(key in current)) return current
      const next = { ...current }
      delete next[key]
      return next
    })
  }

  const focusFirstInvalid = (errors: Record<string, string>) => {
    for (const field of attachment.fields) {
      if (errors[field.key]) {
        inputRefs.current[field.key]?.focus()
        return
      }
    }
  }

  const onSubmit = async (event: FormEvent) => {
    event.preventDefault()
    if (submitting) return
    if (!save) {
      setSubmitError(t('superbot.credential.saveUncheckedHint'))
      return
    }
    const errors: Record<string, string> = {}
    for (const field of attachment.fields) {
      const value = values[field.key] ?? ''
      if (field.required && !value.trim()) {
        errors[field.key] = t('superbot.credential.required', { label: field.label })
      }
    }
    setFieldErrors(errors)
    if (Object.keys(errors).length > 0) {
      setSubmitError(null)
      focusFirstInvalid(errors)
      return
    }
    setSubmitting(true)
    setSubmitError(null)
    const payloadValues: Record<string, string> = {}
    for (const field of attachment.fields) {
      payloadValues[field.key] = values[field.key] ?? ''
    }
    try {
      const result = await submitSuperbotCredential({
        requestId: attachment.requestId,
        site: attachment.site,
        values: payloadValues,
        save: true,
      })
      if (aliveRef.current) setValues({})
      onSaved(result)
    } catch (error) {
      if (aliveRef.current) {
        setSubmitError(t('superbot.credential.failed', { message: describeSuperbotError(error) }))
      }
    } finally {
      if (aliveRef.current) setSubmitting(false)
    }
  }

  const onInputKeyDown = (event: ReactKeyboardEvent<HTMLInputElement>) => {
    if (event.key === 'Escape') {
      event.preventDefault()
      event.stopPropagation()
      onCancel()
    }
  }

  return (
    <div
      className="sb-credential-backdrop"
      role="presentation"
      data-testid="superbot-credential-backdrop"
      onClick={onCancel}
    >
      <form
        ref={dialogRef}
        className="sb-credential-modal"
        role="dialog"
        aria-modal="true"
        aria-labelledby="sb-credential-title"
        data-testid="superbot-credential-modal"
        noValidate
        onClick={(event) => event.stopPropagation()}
        onSubmit={(event) => void onSubmit(event)}
      >
        <header className="sb-credential-head">
          <span className="sb-credential-icon" aria-hidden="true">
            <Icon name="shield" size={18} />
          </span>
          <div className="sb-credential-heading">
            <h2 id="sb-credential-title">{t('superbot.credential.title')}</h2>
            <p className="sb-credential-subtitle" data-testid="superbot-credential-subtitle">
              {t('superbot.credential.subtitle', { site })}
            </p>
          </div>
          <button
            type="button"
            className="sb-iconbtn"
            data-testid="superbot-credential-close"
            aria-label={t('superbot.credential.close')}
            onClick={onCancel}
          >
            <Icon name="x" size={14} />
          </button>
        </header>

        <div className="sb-credential-panel">
          <div className="sb-credential-row sb-credential-site-row">
            <span className="sb-credential-label">{t('superbot.credential.site')}</span>
            <span className="sb-credential-site" data-testid="superbot-credential-site">
              {site}
            </span>
          </div>
          {attachment.fields.map((field) => {
            const error = fieldErrors[field.key]
            const isRevealed = Boolean(revealed[field.key])
            const inputId = `sb-credential-field-${field.key}`
            const errorId = `${inputId}-error`
            return (
              <div className="sb-credential-row sb-credential-field" key={field.key}>
                <label className="sb-credential-label" htmlFor={inputId}>
                  {field.label}
                  {field.required ? (
                    <span className="sb-credential-required" aria-hidden="true">
                      {' '}
                      *
                    </span>
                  ) : null}
                </label>
                <div className="sb-credential-control">
                  <input
                    ref={(node) => {
                      inputRefs.current[field.key] = node
                    }}
                    id={inputId}
                    className={`sb-input sb-credential-input${field.secret ? ' has-toggle' : ''}${error ? ' is-invalid' : ''}`}
                    data-testid={`superbot-credential-input-${field.key}`}
                    type={inputTypeFor(field, isRevealed)}
                    inputMode={inputModeFor(field)}
                    value={values[field.key] ?? ''}
                    placeholder={field.placeholder ?? ''}
                    required={field.required}
                    aria-required={field.required}
                    aria-invalid={Boolean(error)}
                    aria-describedby={error ? errorId : undefined}
                    autoComplete="off"
                    autoCapitalize="off"
                    autoCorrect="off"
                    spellCheck={false}
                    maxLength={4096}
                    disabled={submitting}
                    onChange={(event) => {
                      const next = event.target.value
                      setValues((current) => ({ ...current, [field.key]: next }))
                      clearFieldError(field.key)
                      if (submitError) setSubmitError(null)
                    }}
                    onKeyDown={onInputKeyDown}
                  />
                  {field.secret ? (
                    <button
                      type="button"
                      className={`sb-credential-toggle${isRevealed ? ' is-on' : ''}`}
                      data-testid={`superbot-credential-toggle-${field.key}`}
                      aria-label={
                        isRevealed
                          ? t('superbot.credential.hideSecret', { label: field.label })
                          : t('superbot.credential.showSecret', { label: field.label })
                      }
                      aria-pressed={isRevealed}
                      disabled={submitting}
                      onClick={() =>
                        setRevealed((current) => ({
                          ...current,
                          [field.key]: !current[field.key],
                        }))
                      }
                    >
                      <Icon name="eye" size={15} />
                    </button>
                  ) : null}
                </div>
                {error ? (
                  <p
                    id={errorId}
                    className="sb-credential-field-error"
                    role="alert"
                    data-testid={`superbot-credential-field-error-${field.key}`}
                  >
                    {error}
                  </p>
                ) : null}
              </div>
            )
          })}
        </div>

        <label className="sb-credential-save">
          <input
            type="checkbox"
            data-testid="superbot-credential-save"
            checked={save}
            disabled={submitting}
            onChange={(event) => {
              setSave(event.target.checked)
              setSubmitError(null)
            }}
          />
          <span>{t('superbot.credential.saveCheckbox')}</span>
        </label>
        {!save ? (
          <p className="sb-credential-unchecked" role="status" data-testid="superbot-credential-unchecked">
            {t('superbot.credential.saveUncheckedHint')}
          </p>
        ) : (
          <p className="sb-hint sb-credential-hint">{t('superbot.credential.hint')}</p>
        )}

        {submitError ? (
          <p
            className="sb-credential-submit-error"
            role="alert"
            data-testid="superbot-credential-submit-error"
          >
            {submitError}
          </p>
        ) : null}

        <footer className="sb-credential-footer">
          <button
            type="button"
            className="sb-btn sb-btn-ghost"
            data-testid="superbot-credential-cancel"
            disabled={submitting}
            onClick={onCancel}
          >
            {t('superbot.credential.cancel')}
          </button>
          <button
            type="submit"
            className="sb-btn sb-btn-primary"
            data-testid="superbot-credential-submit"
            disabled={submitting || !save}
          >
            {submitting
              ? t('superbot.credential.submitting')
              : t('superbot.credential.submit')}
          </button>
        </footer>
      </form>
    </div>
  )
}
