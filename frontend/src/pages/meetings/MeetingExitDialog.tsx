// The question a window close asks while a recording is still running.
//
// The host holds the close open and emits an event instead of closing the
// window; this dialog only gives back the two answers the host understands.
// The shell mounts it so it is there whichever page is showing, and it stays
// inert outside a real host: a browser tab or a fixture page has no close for
// the host to intercept, so it never subscribes.

import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react'
import {
  errorCode,
  meetingExitChoice,
  meetingExitPrompt,
  onMeetingExitRequest,
  type MeetingExitRequest,
} from '../../meetings/client'
import { isTauriHost } from '../../host/tauri'
import { useI18n } from '../../i18n/LanguageProvider'
import { errorText } from './MeetingsPage'
import './meetings.css'

/** How often a hidden or dropped event is recovered from host state. */
const PROMPT_POLL_MS = 1000
/** First retry delay when the event listener could not register. */
const LISTENER_RETRY_MS = 100

export default function MeetingExitDialog() {
  const { t } = useI18n()
  const [request, setRequest] = useState<MeetingExitRequest | null>(null)
  // The answer being sent, so a second click cannot race the first one.
  const [pending, setPending] = useState<'continue' | 'stop' | null>(null)
  const [failure, setFailure] = useState<string | null>(null)
  const continueRef = useRef<HTMLButtonElement>(null)
  const requestRef = useRef<MeetingExitRequest | null>(null)
  // Prompts already answered with continue: a duplicate event or an in-flight
  // poll for the same token must not reopen the dialog.
  const handled = useRef<Set<number>>(new Set())
  requestRef.current = request

  const accept = useCallback((event: MeetingExitRequest) => {
    if (event.token !== undefined && handled.current.has(event.token)) return
    setFailure(null)
    setRequest((current) =>
      current && event.token !== undefined && current.token === event.token ? current : event,
    )
    // Tell the host the prompt is on screen; without this acknowledgement the
    // host's bounded fallback would apply the close preference after a delay.
    if (event.token !== undefined) {
      void meetingExitPrompt(event.token).catch(() => {})
    }
  }, [])

  useEffect(() => {
    if (!isTauriHost()) return
    let active = true
    let unsubscribe: (() => void) | null = null
    let retryTimer: number | null = null
    let attempt = 0
    const subscribe = () => {
      void onMeetingExitRequest((event) => {
        // A late event must not reopen the question on an unmounted dialog.
        if (!active) return
        accept(event)
      })
        .then((stop) => {
          // Unmounted while the listener was still registering: drop it here.
          if (active) unsubscribe = stop
          else stop()
        })
        .catch(() => {
          // A failed registration is retried instead of leaving the page
          // deaf to the close prompt forever.
          if (!active) return
          attempt += 1
          retryTimer = window.setTimeout(
            () => {
              retryTimer = null
              if (active) subscribe()
            },
            Math.min(2000, LISTENER_RETRY_MS * attempt),
          )
        })
    }
    subscribe()
    return () => {
      active = false
      if (retryTimer !== null) window.clearTimeout(retryTimer)
      unsubscribe?.()
    }
  }, [accept])

  // Fallback discovery: a prompt emitted while the webview was hidden or while
  // the listener was registering can be lost, and a close blocked on an unseen
  // prompt looks like a dead button. Polling the host's prompt state recovers it
  // as soon as this dialog is mounted again.
  useEffect(() => {
    if (!isTauriHost()) return
    let active = true
    const check = () => {
      if (!active || requestRef.current) return
      void meetingExitPrompt()
        .then((pending) => {
          if (!active || !pending || requestRef.current) return
          accept(pending)
        })
        .catch(() => {})
    }
    check()
    const timer = window.setInterval(check, PROMPT_POLL_MS)
    return () => {
      active = false
      window.clearInterval(timer)
    }
  }, [accept])

  // The answer that keeps the recording is where the keyboard starts. A layout
  // effect puts it there in the same commit as the dialog, so no frame shows an
  // unfocused question.
  useLayoutEffect(() => {
    if (request) continueRef.current?.focus()
  }, [request])

  const answer = useCallback(async (action: 'continue' | 'stop') => {
    setPending(action)
    setFailure(null)
    try {
      await meetingExitChoice(action)
      if (action === 'continue') {
        setRequest((current) => {
          if (current?.token !== undefined) handled.current.add(current.token)
          return null
        })
        setPending(null)
      }
      // `stop` leaves the dialog up with both buttons disabled: the host is
      // already closing the window and has nothing left to answer.
    } catch (error) {
      // The window is still open and the recording is still running.
      setFailure(errorCode(error))
      setPending(null)
    }
  }, [])

  // Esc is the answer that does nothing irreversible.
  useEffect(() => {
    if (!request) return
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return
      event.preventDefault()
      event.stopPropagation()
      if (pending === null) void answer('continue')
    }
    document.addEventListener('keydown', onKeyDown)
    return () => document.removeEventListener('keydown', onKeyDown)
  }, [answer, pending, request])

  if (!request) return null

  return (
    <div className="mtg-backdrop">
      <div
        className="mtg-dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby="mtg-exit-title"
        aria-describedby="mtg-exit-body"
      >
        <h2 id="mtg-exit-title" className="mtg-dialog-head">{t('meetings.exitTitle')}</h2>
        <p id="mtg-exit-body" className="mtg-dialog-body">{t('meetings.exitBody')}</p>
        {failure && (
          <p className="mtg-note-error" role="alert">
            {errorText(t, failure)}
          </p>
        )}
        <div className="mtg-dialog-actions">
          <button
            ref={continueRef}
            type="button"
            className="mtg-btn"
            onClick={() => void answer('continue')}
            disabled={pending !== null}
          >
            {t('meetings.exitContinue')}
          </button>
          <button
            type="button"
            className="mtg-btn mtg-btn-danger"
            onClick={() => void answer('stop')}
            disabled={pending !== null}
          >
            {t('meetings.exitStop')}
          </button>
        </div>
      </div>
    </div>
  )
}
