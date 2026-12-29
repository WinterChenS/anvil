// Typed access to meetings.
//
// Everything here is a host call: the recorder, the files, the transcription
// queue and the player all live in Rust, and the page only reads snapshots and
// sends intents. That is what lets a recording survive leaving the page.

import { invokeHost, isTauriHost, listenHost } from '../host/tauri'

/** `recorded` | `imported`. */
export type MeetingSource = 'recorded' | 'imported'

/**
 * Audio lifecycle. `ready`, `interrupted` and `recoverable` can be played and
 * transcribed; the rest cannot.
 */
export type AudioState = 'recording' | 'ready' | 'interrupted' | 'recoverable' | 'missing' | 'failed'

export interface Meeting {
  id: string
  title: string
  source: string
  createdAt: string
  updatedAt: string
  durationMs: number
  audioState: string
  /** File name inside the meeting folder — never an absolute path. */
  audioRelPath: string
  /** `0` when nothing has ever been published. */
  activeTranscriptVersion: number
  lastErrorCode: string
  /** `dual` or `mic` for a recording, empty for an import. */
  recordingMode: string
  inputDevice: string
  outputDevice: string
}

export interface MeetingPage {
  items: Meeting[]
  total: number
}

/** `queued` | `running` | `succeeded` | `failed` | `canceled` | `interrupted`. */
export type JobStatus = 'queued' | 'running' | 'succeeded' | 'failed' | 'canceled' | 'interrupted'

export interface TranscriptJob {
  jobId: string
  meetingId: string
  modelId: string
  modelRevision: string
  /** `zh` | `en` | `auto`, frozen when the job started. */
  language: string
  status: string
  /** `0..=100`, or `-1` while the engine cannot say. */
  progress: number
  errorCode: string
  version: number
  createdAt: string
  updatedAt: string
}

export interface TranscriptHeader {
  meetingId: string
  version: number
  model: string
  language: string
  createdAt: string
}

export interface TranscriptSegment {
  segmentId: string
  startMs: number
  endMs: number
  text: string
}

export interface TranscriptView {
  header: TranscriptHeader
  segments: TranscriptSegment[]
  total: number
}

export interface MeetingDetail {
  meeting: Meeting
  activeJob: TranscriptJob | null
  transcriptVersions: TranscriptHeader[]
}

/** `idle` | `recording` | `paused` | `finalizing`. */
export type RecordingState = 'idle' | 'recording' | 'paused' | 'finalizing'

export interface RecordingSnapshot {
  recordingId: string
  meetingId: string
  /** `dual` | `mic`. */
  mode: string
  state: string
  /** Effective length: paused stretches are not counted. */
  activeMs: number
  micLevel: number
  systemLevel: number
  errors: string[]
  /** Gaps on either track, filled with silence so the timeline stays true. */
  gaps?: number
  /** Total length of those gaps, in milliseconds. */
  gapMs?: number
  /** Increases on every change; an older snapshot is dropped. */
  revision: number
}

export interface AudioDeviceInfo {
  id: string
  name: string
  kind: string
  isDefault: boolean
}

export interface SkillInstall {
  /** Folder holding `SKILL.md`; the existing one when `installed` is false. */
  path: string
  /** `false` when a copy was already there and was left untouched. */
  installed: boolean
}

/** The snapshot and prompt a conversation drafts from. */
export interface ChatHandoff {
  /** Absolute path of the Markdown snapshot. */
  path: string
  title: string
  version: number
  language: string
  durationMs: number
  /** Segments rendered into the snapshot. */
  segments: number
  prompt: string
}

export interface MeetingCapabilities {
  platform: string
  canCaptureSystem: boolean
  canCaptureMicrophone: boolean
  canTranscribe: boolean
}

/**
 * What the system says about the microphone.
 *
 * `authorized` | `not_determined` (never asked) | `denied` (asked and refused) |
 * `restricted` (policy refuses) | `unavailable` (this build cannot reach the
 * gate at all — a packaging problem, not an answer).
 */
export type MicrophonePermission =
  | 'authorized'
  | 'not_determined'
  | 'denied'
  | 'restricted'
  | 'unavailable'

const PERMISSION_STATES: readonly string[] = [
  'authorized',
  'not_determined',
  'denied',
  'restricted',
  'unavailable',
]

/** A host that does not know the command is not a host that said no. */
function asPermission(value: unknown): MicrophonePermission | null {
  return typeof value === 'string' && PERMISSION_STATES.includes(value)
    ? (value as MicrophonePermission)
    : null
}

export interface ModelStatus {
  id: string
  file: string
  label: string
  license: string
  bytes: number
  bytesOnDisk: number
  installed: boolean
  downloading: boolean
  error: string | null
  /** Legacy builds may have shipped weights inside the installer. */
  bundled?: boolean
  /** `whisper` or `tinyasr`; absent on hosts from before TinyASR. */
  engine?: string
  /** The pack this machine's language setting recommends. */
  recommended?: boolean
}

export interface ModelCatalog {
  models: ModelStatus[]
  finalModel: string
  liveModel: string
}

export type ModelRole = 'final' | 'live'

/** `idle` | `playing` | `paused` | `finished`. */
export type PlaybackStatus = 'idle' | 'playing' | 'paused' | 'finished'

export interface PlaybackState {
  meetingId: string
  state: string
  positionMs: number
  durationMs: number
}

/** `system` follows the operating system; the rest are explicit. */
export type LanguageChoice = 'system' | 'zh' | 'en' | 'auto'

export interface LanguageSetting {
  setting: string
  /** What a job started now would be given. */
  effective: string
  /** What the operating system reports. */
  system: string
}

/** A failure the host reports with a stable code the page can translate. */
export interface WireError {
  code: string
  message: string
}

export function isWireError(value: unknown): value is WireError {
  return (
    typeof value === 'object' &&
    value !== null &&
    typeof (value as WireError).code === 'string' &&
    typeof (value as WireError).message === 'string'
  )
}

/** The host's stable error code, whatever shape the rejection arrived in. */
export function errorCode(error: unknown): string {
  if (isWireError(error)) return error.code
  return 'unknown'
}

/** Event the host emits while a transcription moves through its states. */
export const TRANSCRIPTION_EVENT = 'anvil://meeting-transcription'

export interface TranscriptionEvent {
  jobId: string
  meetingId: string
  status: string
  progress: number
  errorCode: string
  version: number
}

/**
 * Event the host emits when a window close would end a live recording.
 *
 * The host answers the close with `prevent_close()` and asks instead; the
 * payload names the recording so the page knows what the question is about.
 */
export const MEETING_EXIT_EVENT = 'anvil://meeting-exit-requested'

export interface MeetingExitRequest {
  recordingId: string
  state: string
  /** Identifies the host prompt so an acknowledgement cannot dismiss a later one. */
  token?: number
}

export function hasMeetingHost(): boolean {
  return isTauriHost()
}

// ---------------------------------------------------------------- read paths

export function meetingCapabilities(): Promise<MeetingCapabilities> {
  return invokeHost<MeetingCapabilities>('meeting_capabilities')
}

/** The microphone's current state, without asking for anything. */
export async function meetingPermission(): Promise<MicrophonePermission | null> {
  return asPermission(await invokeHost<unknown>('meeting_permission'))
}

/**
 * Ask the system once and report the answer.
 *
 * `not_determined` is what makes this worth calling: the prompt only appears
 * the first time, and it appears here — when the recording page opens — rather
 * than after the reader pressed record.
 */
export async function requestMeetingPermission(): Promise<MicrophonePermission | null> {
  return asPermission(await invokeHost<unknown>('meeting_request_permission'))
}

/** Open the system pane where the microphone is allowed (macOS only). */
export function openMicrophoneSettings(): Promise<void> {
  return invokeHost<void>('meeting_open_privacy_settings')
}

export function meetingDevices(): Promise<AudioDeviceInfo[]> {
  return invokeHost<AudioDeviceInfo[]>('meeting_devices')
}

export function listMeetings(limit = 50, offset = 0): Promise<MeetingPage> {
  return invokeHost<MeetingPage>('meeting_list', { limit, offset })
}

export function meetingDetail(meetingId: string): Promise<MeetingDetail> {
  return invokeHost<MeetingDetail>('meeting_detail', { meetingId })
}

export function meetingTranscript(
  meetingId: string,
  version?: number,
  limit = 500,
  offset = 0,
): Promise<TranscriptView> {
  return invokeHost<TranscriptView>('meeting_transcript', { meetingId, version, limit, offset })
}

export function recordingSnapshot(): Promise<RecordingSnapshot> {
  return invokeHost<RecordingSnapshot>('meeting_recording_snapshot')
}

export function modelStatus(): Promise<ModelStatus> {
  return invokeHost<ModelStatus>('meeting_model_status')
}

export function models(): Promise<ModelCatalog> {
  return invokeHost<ModelCatalog>('meeting_models')
}

export function languageSetting(): Promise<LanguageSetting> {
  return invokeHost<LanguageSetting>('meeting_language')
}

// -------------------------------------------------------------- write paths

export function startMeeting(request: {
  mode?: string
  inputDevice?: string
  outputDevice?: string
  title?: string
}): Promise<RecordingSnapshot> {
  return invokeHost<RecordingSnapshot>('meeting_start', { request })
}

export function pauseRecording(recordingId: string): Promise<RecordingSnapshot> {
  return invokeHost<RecordingSnapshot>('meeting_pause', { recordingId })
}

export function resumeRecording(recordingId: string): Promise<RecordingSnapshot> {
  return invokeHost<RecordingSnapshot>('meeting_resume', { recordingId })
}

export function stopRecording(recordingId: string): Promise<Meeting> {
  return invokeHost<Meeting>('meeting_stop', { recordingId })
}

/** `null` means the dialog was closed without choosing a file. */
/** Ask for one file. Resolves `null` when the dialog was closed. */
export function pickAudio(): Promise<string | null> {
  return invokeHost<string | null>('meeting_pick_audio')
}

/** Import a path `pickAudio` returned. */
export function importMeeting(path: string): Promise<Meeting> {
  return invokeHost<Meeting>('meeting_import', { path })
}

export function cancelImport(): Promise<void> {
  return invokeHost<void>('meeting_cancel_import')
}

/** One line of the rolling transcript shown while recording. */
export interface LiveLine {
  atMs: number
  text: string
}

/** The rolling transcript of the recording in progress. */
export interface LiveLine {
  atMs: number
  text: string
}

export interface LiveView {
  lines: LiveLine[]
  coveredMs: number
  error?: string | null
  lagging?: boolean
  /** Unconfirmed text being re-decoded; replacement semantics, never a committed line. */
  partial?: string
}

/** A stretch of a meeting the reader marked for deletion. */
export interface DeletionRange {
  startMs: number
  endMs: number
}

/** Remember a deletion; applied when the final transcript lands. */
export function meetingMarkDeletion(
  meetingId: string,
  startMs: number,
  endMs: number,
): Promise<DeletionRange[]> {
  return invokeHost<DeletionRange[]>('meeting_mark_deletion', { meetingId, startMs, endMs }).then(
    (ranges) => (Array.isArray(ranges) ? ranges : []),
  )
}

export function meetingPendingDeletions(meetingId: string): Promise<DeletionRange[]> {
  return invokeHost<DeletionRange[]>('meeting_pending_deletions', { meetingId }).then((ranges) =>
    Array.isArray(ranges) ? ranges : [],
  )
}

/** Delete one transcript line, and silence the audio behind it. */
export function meetingDeleteLine(meetingId: string, version: number, segmentId: string): Promise<void> {
  return invokeHost<void>('meeting_delete_line', { meetingId, version, segmentId })
}

/** Delete part of a line: `text` is what remains. */
export function meetingDeleteSelection(
  meetingId: string,
  version: number,
  segmentId: string,
  text: string,
): Promise<void> {
  return invokeHost<void>('meeting_delete_selection', { meetingId, version, segmentId, text })
}

/** One file a meeting produced: the notes the agent wrote, or an image beside them. */
export interface Artifact {
  name: string
  path: string
  /** `html` | `png` | `file` */
  kind: string
  bytes: number
}

export function meetingArtifacts(meetingId: string): Promise<Artifact[]> {
  // A host from before this command existed answers null; a page that asks for
  // files should see "none", not crash on a missing list.
  return invokeHost<Artifact[]>('meeting_artifacts', { meetingId }).then((list) =>
    Array.isArray(list) ? list : [],
  )
}

/** Name an unnamed meeting from the `<title>` in its notes. */
export function meetingAdoptTitle(meetingId: string): Promise<string | null> {
  return invokeHost<string | null>('meeting_adopt_title', { meetingId })
}

export function meetingOpenArtifact(meetingId: string, name: string): Promise<void> {
  return invokeHost<void>('meeting_open_artifact', { meetingId, name })
}

export function meetingArtifactText(meetingId: string, name: string): Promise<string> {
  return invokeHost<string>('meeting_artifact_text', { meetingId, name })
}

/** Whether this meeting asked for an automatic summary when it ended. */
/** Delete several transcript lines and silence their audio. */
export function meetingDeleteLines(
  meetingId: string,
  version: number,
  segmentIds: string[],
): Promise<number> {
  return invokeHost<number>('meeting_delete_lines', { meetingId, version, segmentIds })
}

/**
 * Save the meeting's recording where the user points.
 *
 * Resolves to the path written, or `null` when the dialog was cancelled.
 */
export function exportAudio(meetingId: string): Promise<string | null> {
  return invokeHost<string | null>('meeting_export_audio', { meetingId })
}

export function summaryRequested(meetingId: string): Promise<boolean> {
  return invokeHost<boolean>('meeting_summary_requested', { meetingId })
}

export function setSummaryRequested(meetingId: string, requested: boolean): Promise<boolean> {
  return invokeHost<boolean>('meeting_set_summary_requested', { meetingId, requested })
}

/** Whether a recording also runs the rolling preview. */
export function livePreview(): Promise<boolean> {
  return invokeHost<boolean>('meeting_live_preview')
}

export function setLivePreview(enabled: boolean): Promise<boolean> {
  return invokeHost<boolean>('meeting_set_live_preview', { enabled })
}

/** The meters only. Polled at animation rate while a recording runs, so the
 *  ring around the record button moves with the microphone instead of stepping
 *  once per second with the snapshot. */
export interface Levels {
  state: string
  micLevel: number
  systemLevel: number
  revision: number
}

export function meetingLevels(): Promise<Levels> {
  return invokeHost<Levels>('meeting_levels')
}

export function meetingLiveTranscript(): Promise<LiveView> {
  return invokeHost<LiveView>('meeting_live_transcript')
}

/** Event the host sends when the notes turn for a meeting has finished. */
export const MEETING_NOTES_EVENT = 'anvil://meeting-notes-ready'

export interface MeetingNotesEvent {
  meetingId: string
}

export function onMeetingNotesReady(
  handler: (event: MeetingNotesEvent) => void,
): Promise<() => void> {
  return listenHost<MeetingNotesEvent>(MEETING_NOTES_EVENT, handler)
}

/** Event the host sends the overlay when it changes shape. */
export const MEETING_SHAPE_EVENT = 'anvil://meeting-overlay-shape'

export interface MeetingShapeEvent {
  collapsed: boolean
}

export function onMeetingOverlayShape(
  handler: (event: MeetingShapeEvent) => void,
): Promise<() => void> {
  return listenHost<MeetingShapeEvent>(MEETING_SHAPE_EVENT, handler)
}

/** The floating recorder's state: pinned, and what it controls. */
export interface OverlayView {
  pinned: boolean
  recordingId: string
  state: string
  /** Folded into the square that keeps only the clock. */
  collapsed?: boolean
}

export function meetingOverlay(): Promise<OverlayView> {
  return invokeHost<OverlayView>('meeting_overlay')
}

/** Fold the float into its square, or open it back into the card. */
export function meetingOverlayCollapse(collapsed: boolean): Promise<boolean> {
  return invokeHost<boolean>('meeting_overlay_set_collapsed', { collapsed })
}

export function setMeetingOverlayPinned(pinned: boolean): Promise<OverlayView> {
  return invokeHost<OverlayView>('meeting_overlay_set_pinned', { pinned })
}

export function showMeetingOverlay(): Promise<void> {
  return invokeHost<void>('meeting_overlay_show')
}

export function meetingOverlayFocus(meetingId: string): Promise<void> {
  return invokeHost<void>('meeting_overlay_focus', { meetingId })
}

/** Event the overlay sends the main window when the user goes back. */
export const MEETING_FOCUS_EVENT = 'anvil://meeting-focus'

export interface MeetingFocusEvent {
  meetingId: string
}

export function onMeetingFocus(
  handler: (event: MeetingFocusEvent) => void,
): Promise<() => void> {
  return listenHost<MeetingFocusEvent>(MEETING_FOCUS_EVENT, handler)
}

export function renameMeeting(meetingId: string, title: string): Promise<Meeting> {
  return invokeHost<Meeting>('meeting_rename', { meetingId, title })
}

export function deleteMeeting(meetingId: string): Promise<void> {
  return invokeHost<void>('meeting_delete', { meetingId })
}

export function installModel(modelId: string): Promise<ModelCatalog> {
  return invokeHost<ModelCatalog>('meeting_model_install', { modelId })
}

export function cancelModelDownload(): Promise<ModelCatalog> {
  return invokeHost<ModelCatalog>('meeting_model_cancel')
}

export function selectModel(role: ModelRole, modelId: string): Promise<ModelCatalog> {
  return invokeHost<ModelCatalog>('meeting_model_select', { role, modelId })
}

export function deleteModel(modelId: string): Promise<ModelCatalog> {
  return invokeHost<ModelCatalog>('meeting_model_delete', { modelId })
}

export function setLanguageSetting(language: string): Promise<LanguageSetting> {
  return invokeHost<LanguageSetting>('meeting_set_language', { language })
}

/** `language` empty means "use the setting", which follows the system. */
export function transcribeMeeting(
  meetingId: string,
  language?: string,
): Promise<TranscriptJob> {
  return invokeHost<TranscriptJob>('meeting_transcribe', { meetingId, language })
}

export function cancelTranscription(jobId: string): Promise<TranscriptJob> {
  return invokeHost<TranscriptJob>('meeting_cancel_transcription', { jobId })
}

/** Install the meeting Skill once; a copy the user already has is not replaced. */
export function meetingInstallSkill(): Promise<SkillInstall> {
  return invokeHost<SkillInstall>('meeting_install_skill')
}

/**
 * Write one transcript version as a Markdown snapshot a chat can attach.
 *
 * `version` omitted means the active version, which is what the detail page
 * shows when the reader has not picked one.
 */
export function meetingPrepareChat(meetingId: string, version?: number): Promise<ChatHandoff> {
  return invokeHost<ChatHandoff>('meeting_prepare_chat', { meetingId, version })
}

export function playback(
  meetingId: string,
  action: 'play' | 'pause' | 'seek' | 'status' | 'close',
  positionMs?: number,
): Promise<PlaybackState> {
  return invokeHost<PlaybackState>('meeting_playback', { meetingId, action, positionMs })
}

/** Subscribes to transcription progress. Resolves with an unsubscribe. */
export function onTranscription(
  handler: (event: TranscriptionEvent) => void,
): Promise<() => void> {
  return listenHost<TranscriptionEvent>(TRANSCRIPTION_EVENT, handler)
}

/** Subscribes to the close question. Resolves with an unsubscribe. */
export function onMeetingExitRequest(
  handler: (event: MeetingExitRequest) => void,
): Promise<() => void> {
  return listenHost<MeetingExitRequest>(MEETING_EXIT_EVENT, handler)
}

/**
 * Reads the host's open close prompt, optionally acknowledging it (`ack` is the
 * token from the event or an earlier read). Polling recovers a prompt whose
 * event was dropped while the webview was hidden or reloading.
 */
export function meetingExitPrompt(ack?: number): Promise<MeetingExitRequest | null> {
  return invokeHost<MeetingExitRequest | null>(
    'meeting_exit_prompt',
    ack === undefined ? {} : { ack },
  )
}

/**
 * Answers the close question: `continue` leaves the recording running, `stop`
 * ends and saves it before the host closes the window.
 */
export function meetingExitChoice(action: 'continue' | 'stop'): Promise<void> {
  return invokeHost<void>('meeting_exit_choice', { action })
}

// ------------------------------------------------------------------ helpers

/** `1:04:09`, `04:09` — the clock a meeting is measured in. */
export function formatDuration(ms: number): string {
  if (!Number.isFinite(ms) || ms <= 0) return '00:00'
  const total = Math.floor(ms / 1000)
  const seconds = total % 60
  const minutes = Math.floor(total / 60) % 60
  const hours = Math.floor(total / 3600)
  const pad = (value: number) => String(value).padStart(2, '0')
  return hours > 0 ? `${hours}:${pad(minutes)}:${pad(seconds)}` : `${pad(minutes)}:${pad(seconds)}`
}

/** `[00:12]` — the reference a segment is quoted with. */
export function formatStamp(ms: number): string {
  return `[${formatDuration(ms)}]`
}

/** Whether a meeting's audio can be played and transcribed. */
export function isPlayable(meeting: Meeting): boolean {
  return ['ready', 'interrupted', 'recoverable'].includes(meeting.audioState)
}

/** Whether a job is still going to change state on its own. */
export function isJobActive(job: TranscriptJob | null | undefined): boolean {
  return job?.status === 'queued' || job?.status === 'running'
}
