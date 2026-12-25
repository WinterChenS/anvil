// One meeting: its audio, its transcripts and the transcription controls.
//
// Playback is a host call, not an <audio> element: the page sends an id and an
// action, and the host resolves the file. Nothing here ever holds a path.

import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { Link, useNavigate, useParams } from 'react-router-dom'
import { useI18n } from '../../i18n/LanguageProvider'
import { revealExportedPath } from '../../host/reveal'
import type { MessageKey } from '../../i18n/catalogue'
import Icon from '../../shell/Icon'
import {
  cancelTranscription,
  deleteMeeting,
  errorCode,
  formatDuration,
  formatStamp,
  hasMeetingHost,
  isJobActive,
  isPlayable,
  meetingAdoptTitle,
  meetingDeleteLine,
  meetingDeleteLines,
  meetingDeleteSelection,
  meetingArtifactText,
  meetingArtifacts,
  meetingDetail,
  meetingInstallSkill,
  onMeetingNotesReady,
  meetingOpenArtifact,
  meetingPrepareChat,
  exportAudio,
  meetingTranscript,
  playback,
  renameMeeting,
  setSummaryRequested,
  transcribeMeeting,
  onTranscription,
  type Artifact,
  type MeetingDetail,
  type PlaybackState,
  type TranscriptView,
} from '../../meetings/client'
import { useElapsedMs, useRecording } from '../../meetings/RecordingProvider'
import { parkHandoff } from '../../meetings/handoff'
import StopMeetingDialog from './StopMeetingDialog'
import { errorText, formatWhen } from './MeetingsPage'
import { isUntitledMeetingTitle, meetingDisplayTitle } from './title'
import './meetings.css'

/** How often the player's own position is read back while it runs. */
const PLAYBACK_POLL_MS = 500

/** Segments per transcript request; the list grows one page at a time. */
const SEGMENT_PAGE = 500

const JOB_KEYS: Record<string, MessageKey> = {
  queued: 'meetings.job.queued',
  running: 'meetings.job.running',
  succeeded: 'meetings.job.succeeded',
  failed: 'meetings.job.failed',
  canceled: 'meetings.job.canceled',
  interrupted: 'meetings.job.interrupted',
}

/**
 * `recordingMode` is a host enum, not user text.
 *
 * Printing it uppercased leaked `DUAL` into the header; a value the catalogue
 * does not know is shown as the host wrote it, so an unknown mode never
 * pretends to be one of the two known ones.
 */
const MODE_KEYS: Record<string, MessageKey> = {
  mic: 'meetings.mode.mic',
  dual: 'meetings.mode.dual',
}

export default function MeetingDetailPage() {
  const { t } = useI18n()
  const navigate = useNavigate()
  const { meetingId = '' } = useParams()
  const host = hasMeetingHost()
  const recording = useRecording()
  const elapsed = useElapsedMs(recording.snapshot)

  const [detail, setDetail] = useState<MeetingDetail | null>(null)
  const [transcript, setTranscript] = useState<TranscriptView | null>(null)
  const [version, setVersion] = useState<number | undefined>(undefined)
  const [player, setPlayer] = useState<PlaybackState | null>(null)
  const [failure, setFailure] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const [renaming, setRenaming] = useState(false)
  const [handoffBusy, setHandoffBusy] = useState(false)
  const [askStop, setAskStop] = useState(false)
  const [exportBusy, setExportBusy] = useState(false)
  const [notice, setNotice] = useState<{ text: string; path?: string; error?: boolean } | null>(null)
  const [artifacts, setArtifacts] = useState<Artifact[]>([])
  // The notes being previewed: its text is read once and rendered in a sandboxed
  // frame, so the page never navigates away from the meeting.
  const [preview, setPreview] = useState<{ name: string; html: string } | null>(null)
  // Deleting a line takes its audio with it, so it asks first — and the question
  // names what will disappear rather than saying "delete this?".
  const [pendingDelete, setPendingDelete] = useState<
    | { kind: 'line'; segmentId: string; text: string }
    | { kind: 'selection'; segmentId: string; text: string; removed: string }
    | { kind: 'bulk'; segmentIds: string[] }
    | null
  >(null)
  // Selecting several lines is a different mode, not a different button: a
  // checkbox on every line would clutter the reading view, so the boxes only
  // exist once the reader asked to choose.
  const [bulk, setBulk] = useState(false)
  const [picked, setPicked] = useState<Set<string>>(() => new Set())
  const [selectionMenu, setSelectionMenu] = useState<{
    segmentId: string
    text: string
    removed: string
    x: number
    y: number
  } | null>(null)
  const [moreBusy, setMoreBusy] = useState(false)
  const [draftTitle, setDraftTitle] = useState('')
  const playing = player?.state === 'playing'
  const job = detail?.activeJob ?? null
  // The transcript list is only ever scrolled to follow playback, never owned by
  // it: the reader's own scrolling, a selection or a menu takes the position
  // back until they ask the player to move again.
  const listRef = useRef<HTMLOListElement | null>(null)
  const following = useRef(true)
  const bulkCancelRef = useRef<HTMLButtonElement | null>(null)

  /**
   * Which line the audio is inside, or none.
   *
   * Two guards before the range test: the host's position only counts while it
   * names this very meeting, and the default position of a player that never
   * started is not a position at all. Everything else is derived from the
   * loaded page of segments, so a gap between lines, a version change and a
   * position past what has been paged in all come out as "no mark" without a
   * remembered id to clean up.
   */
  const activeSegmentId = useMemo(() => {
    if (!detail || !transcript || !player) return null
    if (player.meetingId !== detail.meeting.id || player.state === 'idle') return null
    const at = player.positionMs
    const hit = transcript.segments.find((segment) => segment.startMs <= at && at < segment.endMs)
    return hit?.segmentId ?? null
  }, [detail, transcript, player])

  const reloadArtifacts = useCallback(async (id: string) => {
    try {
      const listed = await meetingArtifacts(id)
      setArtifacts(Array.isArray(listed) ? listed : [])
      // An unnamed meeting takes its name from the notes, once, when they exist.
      if (listed.length > 0 && isUntitledMeetingTitle(detail?.meeting.title)) {
        const adopted = await meetingAdoptTitle(id)
        if (adopted) setFailure(null)
      }
    } catch {
      // No notes is the normal case, not a failure worth a banner.
    }
  }, [detail?.meeting.title])

  const reload = useCallback(async () => {
    if (!host || !meetingId) return
    try {
      const next = await meetingDetail(meetingId)
      setDetail(next)
      const wanted = version ?? next.meeting.activeTranscriptVersion
      if (wanted > 0) {
        setTranscript(await meetingTranscript(meetingId, wanted, SEGMENT_PAGE))
      } else {
        setTranscript(null)
      }
      setFailure(null)
    } catch (error) {
      setFailure(errorCode(error))
    }
  }, [host, meetingId, version])

  useEffect(() => {
    void reload()
  }, [reload])

  // The notes appear after a job this page does not run, so they are looked for
  // on every load and while a job is still going.
  useEffect(() => {
    if (!host || !meetingId) return
    void reloadArtifacts(meetingId)
  }, [host, meetingId, reloadArtifacts, detail?.meeting.activeTranscriptVersion])

  // The notes turn runs on the host, so this page only listens: when the turn
  // finishes, the artefacts it wrote are already on disk and one reload lists
  // them. Nothing here can be missed by navigating away.
  useEffect(() => {
    if (!host || !meetingId) return
    let off: (() => void) | undefined
    void onMeetingNotesReady((event) => {
      if (event.meetingId === meetingId) void reloadArtifacts(meetingId)
    })
      .then((unlisten) => {
        off = unlisten
      })
      .catch(() => {})
    return () => off?.()
  }, [host, meetingId, reloadArtifacts])

  // While a job runs, the row is the state: read it back until it settles,
  // rather than trusting an event that may arrive while this page is unmounted.
  useEffect(() => {
    if (!host || !isJobActive(job)) return
    const timer = window.setInterval(() => void reload(), 1500)
    return () => window.clearInterval(timer)
  }, [host, job, reload])

  useEffect(() => {
    if (!host) return
    let unlisten: (() => void) | undefined
    void onTranscription((event) => {
      if (event.meetingId === meetingId) void reload()
    })
      .then((off) => {
        unlisten = off
      })
      .catch(() => {})
    return () => unlisten?.()
  }, [host, meetingId, reload])

  // Entering bulk mode takes the focus to the way out: the button that opened it
  // is gone, and a keyboard user must not be dropped on the page body.
  useEffect(() => {
    if (bulk) bulkCancelRef.current?.focus()
  }, [bulk])

  // `nearest` is the whole courtesy: a line already on screen stays where the
  // reader put it, and only the change of line can move the view.
  useEffect(() => {
    if (!activeSegmentId || !following.current) return
    const rows = listRef.current?.querySelectorAll<HTMLElement>('.mtg-segment-row')
    const row = [...(rows ?? [])].find((item) => item.dataset.segmentId === activeSegmentId)
    row?.scrollIntoView?.({ block: 'nearest' })
  }, [activeSegmentId])

  // The host owns the position; the page only reads it while something plays.
  useEffect(() => {
    if (!host || !meetingId || !playing) return
    const timer = window.setInterval(() => {
      void playback(meetingId, 'status')
        .then((state) => {
          if (state.meetingId === meetingId) setPlayer(state)
        })
        .catch(() => {})
    }, PLAYBACK_POLL_MS)
    return () => window.clearInterval(timer)
  }, [host, meetingId, playing])

  const control = async (action: 'play' | 'pause' | 'seek' | 'close', positionMs?: number) => {
    // A seek only moves a stream that is still open. Once the file has played to
    // its end the host keeps a finished player: seeking it answers with a stale
    // conflict, the page paints "this recording already ended" and the clocks
    // stay at 0 — which is not what "start from this line" means. A position the
    // host cannot seek to is a position to start from, so ask for a new play.
    // The same holds before anything played, and for a state this build does not
    // know yet: anything but playing or paused cannot be moved.
    const moving =
      player !== null &&
      player.meetingId === meetingId &&
      (player.state === 'playing' || player.state === 'paused')
    const verb = action === 'seek' && !moving ? 'play' : action
    try {
      setPlayer(await playback(meetingId, verb, positionMs))
    } catch (error) {
      setFailure(errorCode(error))
    }
  }

  const transcribe = async () => {
    setBusy(true)
    try {
      // No language: the host applies the setting, which follows the system.
      await transcribeMeeting(meetingId)
      await reload()
    } catch (error) {
      setFailure(errorCode(error))
    } finally {
      setBusy(false)
    }
  }

  const stopJob = async () => {
    if (!job) return
    try {
      await cancelTranscription(job.jobId)
      await reload()
    } catch (error) {
      setFailure(errorCode(error))
    }
  }

  /**
   * Continue the transcript that is on screen from where it stopped.
   *
   * The page is appended, not replaced: the host keeps the segments, and the
   * first page must not jump under the reader. A page that lands after the
   * version changed belongs to a list that is no longer shown.
   */
  const loadMore = async () => {
    if (!transcript || moreBusy) return
    setMoreBusy(true)
    try {
      const page = await meetingTranscript(
        meetingId,
        transcript.header.version,
        SEGMENT_PAGE,
        transcript.segments.length,
      )
      setTranscript((current) => {
        if (!current || current.header.version !== page.header.version) return current
        return { ...current, segments: [...current.segments, ...page.segments], total: page.total }
      })
    } catch (error) {
      setFailure(errorCode(error))
    } finally {
      setMoreBusy(false)
    }
  }

  /** The recorder sealed the file; read the meeting back so it shows as ready. */
  const stopLive = async (summary: boolean) => {
    const meeting = await recording.stop()
    if (meeting && summary) {
      try {
        await setSummaryRequested(meeting.id, true)
      } catch {
        setFailure(t('meetings.summaryFailed'))
      }
    }
    await reload()
  }

  const saveTitle = async () => {
    const title = draftTitle.trim()
    setRenaming(false)
    if (!title || title === detail?.meeting.title) return
    try {
      await renameMeeting(meetingId, title)
      await reload()
    } catch (error) {
      setFailure(errorCode(error))
    }
  }

  const remove = async () => {
    try {
      await deleteMeeting(meetingId)
      navigate('/meetings')
    } catch (error) {
      setFailure(errorCode(error))
    }
  }

  /**
   * Prepare the transcript and hand it to a conversation.
   *
   * The Skill goes in first, because the prompt the host returns asks the agent
   * to follow it. Neither call sends anything: they pause here only long enough
   * to park the handoff, and the chat page fills a draft from it. A failed step
   * stops the handoff — leaving half of it behind would offer a draft that
   * mentions a Skill which is not installed.
   */
  const deletePending = async () => {
    const target = pendingDelete
    setPendingDelete(null)
    if (!target || !transcript) return
    const version = transcript.header.version
    try {
      if (target.kind === 'bulk') {
        await meetingDeleteLines(meetingId, version, target.segmentIds)
        setPicked(new Set())
        setBulk(false)
      } else if (target.kind === 'line') {
        await meetingDeleteLine(meetingId, version, target.segmentId)
      } else {
        // The kept text is the line minus what was selected, once.
        const kept = target.text.replace(target.removed, '')
        await meetingDeleteSelection(meetingId, version, target.segmentId, kept)
      }
      await reload()
    } catch (error) {
      setFailure(errorCode(error))
    }
  }

  /**
   * Save the recording next to wherever the user keeps audio.
   *
   * The point is to be able to check the transcript against what was actually
   * captured — channel balance, clipping, a microphone that never opened — so
   * the copy is byte-for-byte.
   */
  const exportRecording = async () => {
    setExportBusy(true)
    try {
      const saved = await exportAudio(meetingId)
      if (saved) setNotice({ text: t('meetings.exportedTo', { path: saved }), path: saved })
    } catch (error) {
      setFailure(errorCode(error))
    } finally {
      setExportBusy(false)
    }
  }

  const handOff = async () => {
    setHandoffBusy(true)
    try {
      await meetingInstallSkill()
      const prepared = await meetingPrepareChat(meetingId, version)
      parkHandoff({
        meetingId,
        title: prepared.title,
        version: prepared.version,
        path: prepared.path,
        prompt: prepared.prompt,
      })
      navigate('/chat?meetingHandoff=1')
    } catch (error) {
      setFailure(errorCode(error))
    } finally {
      setHandoffBusy(false)
    }
  }

  if (!host) {
    return (
      <div className="mtg-page">
        <p className="mtg-note">{t('meetings.noHost')}</p>
      </div>
    )
  }

  if (!detail) {
    return (
      <div className="mtg-page">
        <Link className="mtg-back" to="/meetings/history">
          ← {t('meetings.back')}
        </Link>
        <p className="mtg-note">{failure ? errorText(t, failure) : t('meetings.loading')}</p>
      </div>
    )
  }

  const meeting = detail.meeting
  const playable = isPlayable(meeting)
  const position = player?.meetingId === meeting.id ? player.positionMs : 0
  const duration = meeting.durationMs
  const cipher = Math.max(1, duration)
  // The dock is hidden under `/meetings`, so the meeting being recorded has to
  // carry the same controls itself: otherwise the only way to stop it is back
  // on the list.
  const live = recording.snapshot.meetingId === meetingId && recording.snapshot.state !== 'idle'
  const livePaused = recording.snapshot.state === 'paused'
  const liveSaving = recording.snapshot.state === 'finalizing'
  const gaps = recording.snapshot.gaps ?? 0
  // A meeting can have a published version without its segments being on this
  // page yet (the read is still in flight); either one is enough to hand over.
  const hasTranscript = meeting.activeTranscriptVersion > 0 || transcript !== null
  // `ready` is a sealed or imported file; `interrupted` is a capture that stopped
  // abnormally but whose sealed part is still playable. Anything else (missing,
  // still recording) has nothing worth saving.
  const audioReady =
    (meeting.audioState === 'ready' || meeting.audioState === 'interrupted') &&
    meeting.audioRelPath !== ''
  // The four facts about a meeting read as one line of secondary text, in the
  // order they matter. The stored values keep their own precision: the duration
  // is what the host recorded, and the stamp is the local time it started.
  const modeKey = meeting.recordingMode ? MODE_KEYS[meeting.recordingMode] : undefined
  const meta = [
    meeting.source === 'imported'
      ? t('meetings.source.imported')
      : t('meetings.source.recorded'),
    formatDuration(duration),
    formatWhen(meeting.createdAt),
    meeting.recordingMode ? (modeKey ? t(modeKey) : meeting.recordingMode) : '',
  ].filter((part) => part !== '')

  return (
    <div className="mtg-page mtg-detail">
      {/* The way back is the archive, in both states: `/meetings` is the
          recorder, so leaving a meeting to it would drop the reader in the
          wrong room. The archive keeps its own filter and position. */}
      <Link className="mtg-back" to="/meetings/history">
        ← {t('meetings.back')}
      </Link>

      <header className="mtg-head">
        <div>
          {renaming ? (
            <input
              className="mtg-rename"
              value={draftTitle}
              autoFocus
              aria-label={t('meetings.rename')}
              onChange={(event) => setDraftTitle(event.target.value)}
              onBlur={() => void saveTitle()}
              onKeyDown={(event) => {
                if (event.key === 'Enter') void saveTitle()
                if (event.key === 'Escape') setRenaming(false)
              }}
            />
          ) : (
            <h1>{meetingDisplayTitle(meeting.title, t)}</h1>
          )}
          <div className="mtg-meta-row">
            {meta.map((part, index) => (
              <span key={`${index}-${part}`} className="mtg-meta-part">
                {part}
              </span>
            ))}
          </div>
        </div>
        {live && (
          <div className="mtg-live" role="group" aria-label={t('meetings.dock')}>
            <span className={livePaused ? 'mtg-dot mtg-dot-paused' : 'mtg-dot'} aria-hidden="true" />
            <span className="mtg-dock-time">{formatDuration(elapsed)}</span>
            <span className="mtg-dock-state">
              {liveSaving
                ? t('meetings.state.finalizing')
                : livePaused
                  ? t('meetings.state.paused')
                  : t('meetings.state.recording')}
            </span>
            <button
              type="button"
              className="mtg-dock-btn"
              onClick={() => void (livePaused ? recording.resume() : recording.pause())}
              disabled={recording.busy || liveSaving}
              aria-label={livePaused ? t('meetings.resume') : t('meetings.pause')}
            >
              <Icon name={livePaused ? 'play' : 'pause'} size={13} />
              <span>{livePaused ? t('meetings.resume') : t('meetings.pause')}</span>
            </button>
            <button
              type="button"
              className="mtg-dock-btn mtg-dock-stop"
              onClick={() => setAskStop(true)}
              disabled={recording.busy || liveSaving}
              aria-label={t('meetings.stop')}
            >
              <Icon name="stop" size={13} />
              <span>{t('meetings.stop')}</span>
            </button>
          </div>
        )}
        <div className="mtg-head-actions">
          <button
            type="button"
            className="mtg-btn mtg-btn-quiet"
            onClick={() => void exportRecording()}
            disabled={exportBusy || !audioReady}
            title={audioReady ? undefined : t('meetings.exportNeedsAudio')}
          >
            <Icon name="download" size={14} />
            {exportBusy ? t('meetings.exporting') : t('meetings.exportAudio')}
          </button>
          <button
            type="button"
            className="mtg-btn"
            onClick={() => void handOff()}
            disabled={!hasTranscript || handoffBusy}
            title={hasTranscript ? undefined : t('meetings.handoffNeedsTranscript')}
          >
            {handoffBusy ? t('meetings.handoffPreparing') : t('meetings.handoff')}
          </button>
          <button
            type="button"
            className="mtg-btn"
            onClick={() => {
              setDraftTitle(isUntitledMeetingTitle(meeting.title) ? '' : meeting.title)
              setRenaming(true)
            }}
          >
            {t('meetings.rename')}
          </button>
          <button type="button" className="mtg-btn mtg-btn-quiet mtg-btn-far" onClick={() => void remove()}>
            {t('meetings.deleteShort')}
          </button>
        </div>
      </header>

      <StopMeetingDialog
        open={askStop}
        busy={recording.busy}
        onCancel={() => setAskStop(false)}
        onStop={(summary) => {
          setAskStop(false)
          void stopLive(summary)
        }}
      />

      {notice && (
        <p
          className={notice.error ? 'mtg-note mtg-note-error mtg-export-notice' : 'mtg-hint mtg-export-notice'}
          role={notice.error ? 'alert' : 'status'}
        >
          <span>{notice.text}</span>
          {notice.path ? (
            <button
              type="button"
              className="mtg-btn mtg-btn-quiet mtg-export-reveal"
              data-testid="meeting-export-reveal"
              onClick={() => {
                const target = notice.path
                if (!target) return
                void revealExportedPath(target).catch((cause: unknown) => {
                  setNotice({
                    text: t('common.openFolderFailed', {
                      message: cause instanceof Error ? cause.message : String(cause),
                    }),
                    error: true,
                  })
                })
              }}
            >
              <Icon name="folder" size={12} />
              {t('common.openFolder')}
            </button>
          ) : null}
        </p>
      )}
      {live && gaps > 0 && (
        <p className="mtg-hint">{t('meetings.gapWarning', { count: gaps })}</p>
      )}
      {failure && (
        <p className="mtg-note mtg-note-error" role="alert">
          {errorText(t, failure)}
        </p>
      )}
      {meeting.lastErrorCode && (
        <p className="mtg-note mtg-note-error" role="alert">
          {errorText(t, meeting.lastErrorCode)}
        </p>
      )}

      <section className="mtg-section" aria-label={t('meetings.player')}>
        {playable ? (
          <div className="mtg-player">
            <button
              type="button"
              className="mtg-play"
              onClick={() => {
                following.current = true
                void control(playing ? 'pause' : 'play')
              }}
              aria-label={playing ? t('meetings.pause') : t('meetings.play')}
            >
              <Icon name={playing ? 'pause' : 'play'} size={16} />
            </button>
            {/* One row, one baseline: the button, the two clocks and the track
                are centred on the same line, so the thumb never floats above
                the number it belongs to. */}
            <span className="mtg-time" aria-live="off">
              {formatDuration(position)}
            </span>
            <input
              className="mtg-seek"
              type="range"
              min={0}
              max={cipher}
              step={100}
              value={Math.min(position, cipher)}
              aria-label={t('meetings.seek')}
              onChange={(event) => void control('seek', Number(event.target.value))}
            />
            <span className="mtg-time mtg-time-total">{formatDuration(duration)}</span>
          </div>
        ) : (
          <div className="mtg-player">
            <p className="mtg-hint">
              {errorText(t, meeting.lastErrorCode) || t('meetings.noAudio')}
            </p>
          </div>
        )}
      </section>

      {artifacts.length > 0 && (
        <section className="mtg-section" aria-label={t('meetings.artifacts')}>
          <div className="mtg-transcript-head">
            <span className="mtg-section-title">{t('meetings.artifacts')}</span>
          </div>
          <ul className="mtg-artifacts">
            {artifacts.map((artifact) => (
              <li key={artifact.name} className="mtg-artifact">
                <span className="mtg-artifact-icon" aria-hidden="true">
                  <Icon name={artifact.kind === 'html' ? 'file' : 'archive'} size={15} />
                </span>
                <span className="mtg-artifact-main">
                  <span className="mtg-artifact-name">{artifact.name}</span>
                  <span className="mtg-artifact-meta">{Math.max(1, Math.round(artifact.bytes / 1024))} KB</span>
                </span>
                {artifact.kind === 'html' && (
                  <button
                    type="button"
                    className="mtg-btn"
                    onClick={() =>
                      void meetingArtifactText(meetingId, artifact.name)
                        .then((html) => setPreview({ name: artifact.name, html }))
                        .catch((error) => setFailure(errorCode(error)))
                    }
                  >
                    {t('meetings.artifact.preview')}
                  </button>
                )}
                <button
                  type="button"
                  className="mtg-btn mtg-btn-quiet"
                  onClick={() =>
                    void meetingOpenArtifact(meetingId, artifact.name).catch((error) =>
                      setFailure(errorCode(error)),
                    )
                  }
                >
                  {t('meetings.artifact.open')}
                </button>
              </li>
            ))}
          </ul>
        </section>
      )}

      <section className="mtg-section" aria-label={t('meetings.transcript')}>
        <div className="mtg-transcript-head">
          <span className="mtg-section-title">{t('meetings.transcript')}</span>
          {detail.transcriptVersions.length > 0 && (
            <select
              className="mtg-select"
              value={version ?? meeting.activeTranscriptVersion}
              aria-label={t('meetings.version')}
              onChange={(event) => setVersion(Number(event.target.value))}
            >
              {detail.transcriptVersions.map((header) => (
                <option key={header.version} value={header.version}>
                  {t('meetings.versionOption', {
                    version: header.version,
                    language: header.language,
                  })}
                </option>
              ))}
            </select>
          )}
          {transcript && bulk && (
            <>
              <button
                ref={bulkCancelRef}
                type="button"
                className="mtg-btn mtg-btn-quiet"
                onClick={() => {
                  setPicked(new Set())
                  setBulk(false)
                  following.current = true
                }}
              >
                {t('meetings.bulkCancel')}
              </button>
              {/* Only after something is ticked: an empty bulk delete is a button
                  that can only fail. */}
              {picked.size > 0 && (
                <button
                  type="button"
                  className="mtg-btn mtg-btn-danger"
                  onClick={() =>
                    setPendingDelete({ kind: 'bulk', segmentIds: [...picked] })
                  }
                >
                  {t('meetings.bulkDelete', { count: picked.size })}
                </button>
              )}
            </>
          )}
          {transcript && !bulk && transcript.segments.length > 0 && (
            <button
              type="button"
              className="mtg-btn mtg-btn-quiet"
              onClick={() => {
                setPicked(new Set())
                setBulk(true)
                // Ticking lines is reading at the reader's pace, not the audio's.
                following.current = false
              }}
            >
              {t('meetings.bulkSelect')}
            </button>
          )}
          {/* With a transcript on screen a second pass runs underneath it, so the
              head carries the progress. Without one, the body card owns it. */}
          {job && isJobActive(job) && transcript ? (
            <span className="mtg-job">
              <span>
                {t(JOB_KEYS[job.status] ?? 'meetings.job.running')}
                {job.progress >= 0 ? ` ${job.progress}%` : ''}
              </span>
              <button type="button" className="mtg-btn mtg-btn-quiet" onClick={() => void stopJob()}>
                {t('meetings.cancel')}
              </button>
            </span>
          ) : (
            <button
              type="button"
              className="mtg-btn"
              onClick={() => void transcribe()}
              disabled={!playable || busy}
            >
              {meeting.activeTranscriptVersion > 0 ? t('meetings.retranscribe') : t('meetings.transcribe')}
            </button>
          )}
          {job?.status === 'failed' && job.errorCode && (
            <span className="mtg-note-error">{errorText(t, job.errorCode)}</span>
          )}
        </div>

        {transcript ? (
          transcript.segments.length > 0 ? (
            <ol
              ref={listRef}
              className="mtg-segments"
              // A wheel or a drag is the reader taking the position back.
              onWheel={() => {
                following.current = false
              }}
              onTouchMove={() => {
                following.current = false
              }}
            >
              {bulk && (
                <li className="mtg-bulk-bar" role="note">
                  <span>
                    {picked.size === 0
                      ? t('meetings.bulkHint')
                      : t('meetings.bulkSelected', { count: picked.size })}
                  </span>
                </li>
              )}
              {transcript.segments.map((segment) => (
                <li
                  key={segment.segmentId}
                  data-segment-id={segment.segmentId}
                  aria-current={segment.segmentId === activeSegmentId ? 'true' : undefined}
                  className={`mtg-segment-row${bulk ? ' is-bulk' : ''}${
                    segment.segmentId === activeSegmentId ? ' is-active' : ''
                  }`}
                >
                  {/* Not a button: text has to be selectable with a drag, and
                      browsers do not let you select inside a button. Seeking is
                      the timestamp's job. */}
                  <div
                    className="mtg-segment"
                    onMouseUp={(event) => {
                      // A selection inside this line offers to delete it: the text
                      // goes, and the stretch of audio it covered is silenced.
                      const selection = window.getSelection()
                      const picked = selection?.toString().trim() ?? ''
                      if (!picked || !selection || selection.rangeCount === 0) {
                        setSelectionMenu(null)
                        return
                      }
                      const row = event.currentTarget.querySelector('.mtg-segment-text')
                      if (!row || !selection.anchorNode || !row.contains(selection.anchorNode)) return
                      // Reading with the mouse in hand outranks the audio's place.
                      following.current = false
                      setSelectionMenu({
                        segmentId: segment.segmentId,
                        text: segment.text,
                        removed: picked,
                        x: event.clientX,
                        y: event.clientY,
                      })
                    }}
                  >
                    <button
                      type="button"
                      className="mtg-stamp mtg-stamp-button"
                      onClick={() => {
                        following.current = true
                        void control('seek', segment.startMs)
                      }}
                      title={t('meetings.seekHere')}
                    >
                      {formatStamp(segment.startMs)}
                    </button>
                    <span className="mtg-segment-text">{segment.text}</span>
                  </div>
                  {bulk ? (
                    <label className="mtg-pick">
                      <input
                        type="checkbox"
                        checked={picked.has(segment.segmentId)}
                        onChange={() =>
                          setPicked((previous) => {
                            const next = new Set(previous)
                            if (next.has(segment.segmentId)) next.delete(segment.segmentId)
                            else next.add(segment.segmentId)
                            return next
                          })
                        }
                        aria-label={t('meetings.pickLine')}
                      />
                    </label>
                  ) : (
                    <button
                      type="button"
                      className="mtg-row-delete"
                      onClick={() =>
                        setPendingDelete({ kind: 'line', segmentId: segment.segmentId, text: segment.text })
                      }
                      aria-label={t('meetings.deleteLine')}
                      title={t('meetings.deleteLine')}
                    >
                      <Icon name="trash" size={13} />
                    </button>
                  )}
                </li>
              ))}
            </ol>
          ) : (
            // A published version can hold no lines at all — a pass over silence,
            // an empty take. The card closes up and says so in one quiet line
            // instead of a toolbar over blank space.
            <p className="mtg-transcript-empty">{t('meetings.noTranscriptLines')}</p>
          )
        ) : job && isJobActive(job) ? (
          // An import lands here with the job already queued. A blank "no
          // transcript yet" while a minute-long pass runs reads as idle; this
          // says what is happening, how far it is, and that leaving is safe.
          <div className="mtg-working" role="status" aria-live="polite" data-testid="meetings-working">
            <span className="mtg-spinner" aria-hidden="true" />
            <div className="mtg-working-copy">
              <strong>
                {job.status === 'queued' ? t('meetings.working.queued') : t('meetings.working.running')}
              </strong>
              <span>{t('meetings.working.hint')}</span>
            </div>
            <span
              className="mtg-working-bar"
              data-known={job.progress >= 0}
              role="progressbar"
              aria-valuemin={0}
              aria-valuemax={100}
              aria-valuenow={job.progress >= 0 ? job.progress : undefined}
              aria-label={t('meetings.working.running')}
            >
              <i style={job.progress >= 0 ? { width: `${job.progress}%` } : undefined} />
            </span>
            <button type="button" className="mtg-btn mtg-btn-quiet" onClick={() => void stopJob()}>
              {t('meetings.cancel')}
            </button>
          </div>
        ) : (
          <p className="mtg-empty">{t('meetings.noTranscript')}</p>
        )}
        {transcript && transcript.segments.length < transcript.total && (
          <div className="mtg-more">
            <p className="mtg-hint">
              {t('meetings.segmentPage', {
                shown: transcript.segments.length,
                total: transcript.total,
              })}
            </p>
            <button
              type="button"
              className="mtg-btn"
              onClick={() => void loadMore()}
              disabled={moreBusy}
            >
              {moreBusy ? t('meetings.loading') : t('meetings.segmentMore')}
            </button>
          </div>
        )}
      </section>

      {selectionMenu && (
        <button
          type="button"
          className="mtg-selection-bubble"
          style={{ left: selectionMenu.x, top: selectionMenu.y - 34 }}
          onClick={() => {
            setPendingDelete({
              kind: 'selection',
              segmentId: selectionMenu.segmentId,
              text: selectionMenu.text,
              removed: selectionMenu.removed,
            })
            setSelectionMenu(null)
          }}
        >
          {t('meetings.deleteSelection')}
        </button>
      )}

      {pendingDelete && (
        <div className="mtg-backdrop">
          <div className="mtg-dialog" role="dialog" aria-modal="true" aria-labelledby="mtg-delete-title">
            <h2 id="mtg-delete-title" className="mtg-dialog-head">
              {t('meetings.deleteConfirmTitle')}
            </h2>
            <p className="mtg-dialog-body">
              {pendingDelete.kind === 'line'
                ? t('meetings.deleteConfirmLine')
                : pendingDelete.kind === 'bulk'
                  ? t('meetings.deleteConfirmBulk', { count: pendingDelete.segmentIds.length })
                  : t('meetings.deleteConfirmSelection', { text: pendingDelete.removed })}
            </p>
            {pendingDelete.kind !== 'bulk' && (
              <p className="mtg-dialog-body mtg-dialog-quote">
                {pendingDelete.kind === 'line' ? pendingDelete.text : pendingDelete.removed}
              </p>
            )}
            <div className="mtg-dialog-actions">
              <button type="button" className="mtg-btn" onClick={() => setPendingDelete(null)} autoFocus>
                {t('meetings.cancel')}
              </button>
              <button
                type="button"
                className="mtg-btn mtg-btn-danger"
                onClick={() => void deletePending()}
              >
                {t('meetings.deleteShort')}
              </button>
            </div>
          </div>
        </div>
      )}

      {preview && (
        <div className="mtg-backdrop">
          <div className="mtg-preview" role="dialog" aria-modal="true" aria-label={preview.name}>
            <header className="mtg-preview-head">
              <span>{preview.name}</span>
              <div className="mtg-preview-actions">
                <button
                  type="button"
                  className="mtg-btn mtg-btn-quiet"
                  onClick={() => void meetingOpenArtifact(meetingId, preview.name)}
                >
                  {t('meetings.artifact.open')}
                </button>
                <button type="button" className="mtg-btn" onClick={() => setPreview(null)}>
                  {t('meetings.close')}
                </button>
              </div>
            </header>
            {/* The notes are a self-contained page the agent wrote. Scripts run so
                its own 导出 PNG button works; the frame gets an opaque origin, so
                it cannot reach this window or the host. */}
            <iframe
              className="mtg-preview-frame"
              title={preview.name}
              sandbox="allow-scripts allow-downloads"
              srcDoc={preview.html}
            />
          </div>
        </div>
      )}
    </div>
  )
}
