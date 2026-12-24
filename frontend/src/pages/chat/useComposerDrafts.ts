import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type Dispatch,
  type SetStateAction,
} from 'react'
import { sanitizeComposerText } from './composerText'

/** A file/dir/skill reference attached to the composer draft. */
export type Attachment = {
  id: string
  name: string
  kind: 'file' | 'dir' | 'skill'
  /** Absolute path the host resolves; absent for sample rows. */
  path?: string
  size?: string
  /** Display token in the draft (`[图片1]`, `[文件1]`); the agent gets the real path. */
  alias?: string
}

type Draft = { text: string; attachments: Attachment[] }
type DraftMap = Record<string, Draft>

export const DRAFT_STORE_KEY = 'anvil.chat.drafts'

/** Debounce before the draft map is serialised and written to localStorage. */
export const DRAFT_SAVE_DELAY = 250

export const EMPTY_ATTACHMENTS: Attachment[] = []

/** Read the per-conversation drafts, discarding malformed stored rows. */
export function loadDraftMap(): DraftMap {
  try {
    const raw = window.localStorage.getItem(DRAFT_STORE_KEY)
    if (!raw) return {}
    const parsed = JSON.parse(raw) as unknown
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return {}
    const out: DraftMap = {}
    for (const [key, value] of Object.entries(parsed as Record<string, unknown>)) {
      if (!value || typeof value !== 'object') continue
      const entry = value as { text?: unknown; attachments?: unknown }
      const attachments = Array.isArray(entry.attachments)
        ? entry.attachments.filter(
            (item): item is Attachment =>
              Boolean(item) &&
              typeof item === 'object' &&
              typeof (item as Attachment).id === 'string' &&
              typeof (item as Attachment).name === 'string' &&
              ((item as Attachment).kind === 'file' ||
                (item as Attachment).kind === 'dir' ||
                (item as Attachment).kind === 'skill'),
          )
        : []
      out[key] = {
        text: typeof entry.text === 'string' ? sanitizeComposerText(entry.text) : '',
        attachments,
      }
    }
    return out
  } catch {
    return {}
  }
}

/**
 * Composer drafts belong to their conversation, not to the page around the
 * composer. Keeping the map here means a keystroke only re-renders the
 * composer instead of the whole transcript, while `draftKey` still restores
 * each conversation's text and attachment chips independently.
 *
 * localStorage is written after a short pause instead of synchronously on every
 * keystroke: `JSON.stringify` of every stored draft is otherwise on the typing
 * path. Pending changes are flushed when the conversation changes, when the
 * page is hidden/closed and when the composer unmounts.
 */
export function useComposerDrafts({
  draftKey,
  sample,
  fallbackText = '',
  fallbackAttachments = EMPTY_ATTACHMENTS,
}: {
  draftKey: string
  sample: boolean
  fallbackText?: string
  fallbackAttachments?: Attachment[]
}): {
  text: string
  attachments: Attachment[]
  setText: Dispatch<SetStateAction<string>>
  setAttachments: Dispatch<SetStateAction<Attachment[]>>
} {
  const [drafts, setDrafts] = useState<DraftMap>(() => (sample ? {} : loadDraftMap()))
  const draftsRef = useRef(drafts)
  draftsRef.current = drafts
  const sampleRef = useRef(sample)
  sampleRef.current = sample
  const timerRef = useRef<number | null>(null)
  /** Last map successfully written (or loaded); identity detects edits. */
  const persistedRef = useRef(drafts)
  const hydratedRef = useRef(false)

  const flush = useCallback(() => {
    if (timerRef.current !== null) {
      window.clearTimeout(timerRef.current)
      timerRef.current = null
    }
    if (sampleRef.current || draftsRef.current === persistedRef.current) return
    try {
      window.localStorage.setItem(DRAFT_STORE_KEY, JSON.stringify(draftsRef.current))
      persistedRef.current = draftsRef.current
    } catch {
      // Best effort: a full or disabled storage must not break typing.
    }
  }, [])

  const schedule = useCallback(() => {
    if (sampleRef.current) return
    if (timerRef.current !== null) window.clearTimeout(timerRef.current)
    timerRef.current = window.setTimeout(() => {
      timerRef.current = null
      flush()
    }, DRAFT_SAVE_DELAY)
  }, [flush])

  // Hydration is not an edit: don't rewrite the stored map on first render.
  useEffect(() => {
    if (!hydratedRef.current) {
      hydratedRef.current = true
      return
    }
    schedule()
  }, [drafts, schedule])

  // Leaving a conversation (or changing its key after the first send creates a
  // real session id) must not lose the last few keystrokes waiting on the timer.
  const previousKey = useRef(draftKey)
  useEffect(() => {
    if (previousKey.current === draftKey) return
    previousKey.current = draftKey
    flush()
  }, [draftKey, flush])

  useEffect(() => {
    window.addEventListener('pagehide', flush)
    return () => {
      window.removeEventListener('pagehide', flush)
      flush()
    }
  }, [flush])

  const activeDraft = drafts[draftKey]
  const text = sanitizeComposerText(activeDraft?.text ?? fallbackText)
  const attachments = activeDraft?.attachments ?? fallbackAttachments

  const setText = useCallback(
    (value: SetStateAction<string>) => {
      setDrafts((previous) => {
        const current = previous[draftKey] ?? {
          text: fallbackText,
          attachments: fallbackAttachments,
        }
        const next = sanitizeComposerText(
          typeof value === 'function'
            ? (value as (current: string) => string)(current.text)
            : value,
        )
        return { ...previous, [draftKey]: { ...current, text: next } }
      })
    },
    [draftKey, fallbackText, fallbackAttachments],
  )

  const setAttachments = useCallback(
    (value: SetStateAction<Attachment[]>) => {
      setDrafts((previous) => {
        const current = previous[draftKey] ?? {
          text: fallbackText,
          attachments: fallbackAttachments,
        }
        const next =
          typeof value === 'function'
            ? (value as (current: Attachment[]) => Attachment[])(current.attachments)
            : value
        return { ...previous, [draftKey]: { ...current, attachments: next } }
      })
    },
    [draftKey, fallbackText, fallbackAttachments],
  )

  return { text, attachments, setText, setAttachments }
}
