// Per-schedule inline editor state shared by every attachment occurrence.
//
// A scheduled-task card that expands in the chat owns one state entry keyed by
// `scheduleId`: the real host record fetched by `schedule_overview`, the local
// draft, and the in-flight flags for `schedule_save` / `schedule_toggle`. The
// state lives on the page so an unrelated timeline re-render keeps an open
// editor and its draft; cancelling or collapsing closes it without writing.

import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { useI18n } from '../../i18n/LanguageProvider'
import { parseCron } from '../schedules/cron'
import {
  loadSchedules,
  saveSchedule,
  toggleSchedule,
  utcOffsetMinutes,
  type ScheduleDraft,
  type ScheduleRecord,
} from '../schedules/client'
import { describeSuperbotError } from './client'

export interface ScheduleInlineDraft {
  name: string
  cron: string
  timeZone: string
  prompt: string
}

export type ScheduleInlineLoad = 'idle' | 'loading' | 'ready' | 'error'

export interface ScheduleInlineState {
  expanded: boolean
  load: ScheduleInlineLoad
  loadError: string
  record: ScheduleRecord | null
  draft: ScheduleInlineDraft
  /** Client validation or host rejection from save/toggle. */
  error: string
  /** Subtle saved/toggled confirmation after a real host write. */
  notice: string
  saving: boolean
  toggling: boolean
}

export interface ScheduleInlineController {
  states: Record<string, ScheduleInlineState>
  toggle: (scheduleId: string) => void
  retry: (scheduleId: string) => void
  cancel: (scheduleId: string) => void
  setDraftField: (scheduleId: string, field: keyof ScheduleInlineDraft, value: string) => void
  save: (scheduleId: string) => void
  setEnabled: (scheduleId: string, enabled: boolean) => void
}

function draftFromRecord(record: ScheduleRecord): ScheduleInlineDraft {
  return {
    name: record.name,
    cron: record.cron,
    timeZone: record.timeZone,
    prompt: record.prompt,
  }
}

function closedState(record: ScheduleRecord | null): ScheduleInlineState {
  return {
    expanded: false,
    load: 'idle',
    loadError: '',
    record,
    draft: record
      ? draftFromRecord(record)
      : { name: '', cron: '', timeZone: '', prompt: '' },
    error: '',
    notice: '',
    saving: false,
    toggling: false,
  }
}

/**
 * Owns every inline schedule panel on the Super Bot page. `onMutated` fires
 * only after a successful `schedule_save` or `schedule_toggle`, so the caller
 * can refresh the sidebar with the real host row.
 */
export function useScheduleInlineController(onMutated?: () => void): ScheduleInlineController {
  const { t } = useI18n()
  const [states, setStates] = useState<Record<string, ScheduleInlineState>>({})
  const statesRef = useRef<Record<string, ScheduleInlineState>>({})
  const seqRef = useRef<Record<string, number>>({})
  const aliveRef = useRef(true)
  const tRef = useRef(t)
  const onMutatedRef = useRef(onMutated)
  tRef.current = t
  onMutatedRef.current = onMutated

  useEffect(() => {
    aliveRef.current = true
    return () => {
      aliveRef.current = false
      for (const id of Object.keys(seqRef.current)) {
        seqRef.current[id] += 1
      }
    }
  }, [])

  const read = useCallback(
    (scheduleId: string): ScheduleInlineState | undefined => statesRef.current[scheduleId],
    [],
  )

  const write = useCallback((scheduleId: string, patch: Partial<ScheduleInlineState>) => {
    const current = statesRef.current[scheduleId] ?? closedState(null)
    const next = { ...current, ...patch }
    const merged = { ...statesRef.current, [scheduleId]: next }
    statesRef.current = merged
    if (aliveRef.current) setStates(merged)
  }, [])

  const load = useCallback(
    (scheduleId: string) => {
      const seq = (seqRef.current[scheduleId] ?? 0) + 1
      seqRef.current[scheduleId] = seq
      write(scheduleId, {
        expanded: true,
        load: 'loading',
        loadError: '',
        error: '',
        notice: '',
        saving: false,
        toggling: false,
      })
      void (async () => {
        try {
          const view = await loadSchedules()
          if (!aliveRef.current || seqRef.current[scheduleId] !== seq) return
          const rows = Array.isArray(view?.schedules) ? view.schedules : null
          if (!rows) {
            write(scheduleId, {
              load: 'error',
              loadError: tRef.current('superbot.attachment.schedule.loadError', {
                message: 'schedule_overview returned no schedules',
              }),
            })
            return
          }
          const found = rows.find((row) => row?.id === scheduleId)
          if (!found) {
            write(scheduleId, {
              load: 'error',
              loadError: tRef.current('superbot.attachment.schedule.notFound', { id: scheduleId }),
            })
            return
          }
          write(scheduleId, {
            load: 'ready',
            loadError: '',
            record: found,
            draft: draftFromRecord(found),
            error: '',
            notice: '',
          })
        } catch (cause) {
          if (!aliveRef.current || seqRef.current[scheduleId] !== seq) return
          write(scheduleId, {
            load: 'error',
            loadError: tRef.current('superbot.attachment.schedule.loadError', {
              message: describeSuperbotError(cause),
            }),
          })
        }
      })()
    },
    [write],
  )

  const close = useCallback(
    (scheduleId: string) => {
      const current = read(scheduleId)
      if (!current) return
      if (current.saving || current.toggling) return
      seqRef.current[scheduleId] = (seqRef.current[scheduleId] ?? 0) + 1
      write(scheduleId, closedState(current.record))
    },
    [read, write],
  )

  const toggle = useCallback(
    (scheduleId: string) => {
      const current = read(scheduleId)
      if (current && (current.saving || current.toggling)) return
      if (current?.expanded) {
        seqRef.current[scheduleId] = (seqRef.current[scheduleId] ?? 0) + 1
        write(scheduleId, closedState(current.record))
        return
      }
      load(scheduleId)
    },
    [load, read, write],
  )

  const retry = useCallback(
    (scheduleId: string) => {
      const current = read(scheduleId)
      if (current && (current.saving || current.toggling)) return
      load(scheduleId)
    },
    [load, read],
  )

  const cancel = useCallback(
    (scheduleId: string) => {
      close(scheduleId)
    },
    [close],
  )

  const setDraftField = useCallback(
    (scheduleId: string, field: keyof ScheduleInlineDraft, value: string) => {
      const current = read(scheduleId)
      if (!current || current.saving || current.toggling) return
      write(scheduleId, {
        draft: { ...current.draft, [field]: value },
        error: '',
        notice: '',
      })
    },
    [read, write],
  )

  const save = useCallback(
    (scheduleId: string) => {
      const current = read(scheduleId)
      if (
        !current ||
        !current.expanded ||
        current.load !== 'ready' ||
        !current.record ||
        current.saving ||
        current.toggling
      ) {
        return
      }
      const record = current.record
      const name = current.draft.name.trim()
      if (!name) {
        write(scheduleId, {
          error: tRef.current('schedules.validation.nameRequired'),
          notice: '',
        })
        return
      }
      const cron = current.draft.cron.trim()
      if (!parseCron(cron)) {
        write(scheduleId, {
          error: tRef.current('schedules.validation.cronInvalid'),
          notice: '',
        })
        return
      }
      const timeZone = current.draft.timeZone.trim()
      const prompt = current.draft.prompt.trim() || name
      const draft: ScheduleDraft = {
        id: record.id,
        name,
        cron,
        timeZone,
        utcOffsetMinutes: utcOffsetMinutes(),
        agentId: record.agentId,
        prompt,
        permission: record.permission,
        outputTarget: record.outputTarget,
        channelId: record.channelId ?? '',
        channelPeerKey: record.channelPeerKey ?? '',
        notifyChannelId: record.notifyChannelId ?? '',
        notifyChannelPeerKey: record.notifyChannelPeerKey ?? '',
        enabled: record.enabled,
      }
      write(scheduleId, { saving: true, error: '', notice: '' })
      void (async () => {
        try {
          const saved = await saveSchedule(draft)
          if (!aliveRef.current) return
          write(scheduleId, {
            saving: false,
            record: saved,
            draft: draftFromRecord(saved),
            error: '',
            notice: tRef.current('schedules.notice.saved', { name: saved.name }),
          })
          onMutatedRef.current?.()
        } catch (cause) {
          if (!aliveRef.current) return
          write(scheduleId, { saving: false, error: describeSuperbotError(cause) })
        }
      })()
    },
    [read, write],
  )

  const setEnabled = useCallback(
    (scheduleId: string, enabled: boolean) => {
      const current = read(scheduleId)
      if (
        !current ||
        current.load !== 'ready' ||
        !current.record ||
        current.saving ||
        current.toggling ||
        current.record.enabled === enabled
      ) {
        return
      }
      const record = current.record
      write(scheduleId, { toggling: true, error: '', notice: '' })
      void (async () => {
        try {
          const saved = await toggleSchedule(record.id, enabled)
          if (!aliveRef.current) return
          write(scheduleId, {
            toggling: false,
            record: saved,
            error: '',
            notice: tRef.current('schedules.notice.toggleLive', {
              name: saved.name,
              state: tRef.current(
                saved.enabled ? 'schedules.state.enabled' : 'schedules.state.paused',
              ),
            }),
          })
          onMutatedRef.current?.()
        } catch (cause) {
          if (!aliveRef.current) return
          write(scheduleId, { toggling: false, error: describeSuperbotError(cause) })
        }
      })()
    },
    [read, write],
  )

  return useMemo(
    () => ({ states, toggle, retry, cancel, setDraftField, save, setEnabled }),
    [states, toggle, retry, cancel, setDraftField, save, setEnabled],
  )
}
