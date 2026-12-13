//! The meeting database: one file, its own schema version, one transaction per
//! state change.
//!
//! This is deliberately a second SQLite file rather than more tables in the
//! session ledger. Meetings are a product surface with their own lifecycle, and
//! a damaged meeting database must leave conversations, models and settings
//! untouched — which is only true if they are not in the same file.

use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};

use super::layout::{MeetingLayout, probe_wav};
use super::model::{
    self, AUDIO_INTERRUPTED, AUDIO_MISSING, AUDIO_READY, AUDIO_RECORDING, AUDIO_RECOVERABLE,
    JOB_INTERRUPTED, JOB_QUEUED, JOB_RUNNING, Meeting, NewMeeting, Segment, TranscriptHeader,
    TranscriptJob, codes,
};
use super::wav::WavSink;
use super::{Error, Result};

/// Schema version this build writes. Bumped only with a migration in
/// [`Store::migrate`].
///
/// 2 adds `meeting_settings`, which holds the transcription language: a choice
/// about meetings, kept with the meetings rather than in the app's
/// `preferences.json`, whose format is a contract with the old host.
const SCHEMA_VERSION: i64 = 2;

/// A meeting is not listed while its files are being removed.
const CLEANUP_PENDING: &str = "pending";

/// One row to insert into `transcript_jobs`.
#[derive(Debug, Clone, Default)]
pub struct NewJob<'a> {
    pub job_id: &'a str,
    pub meeting_id: &'a str,
    pub model_id: &'a str,
    pub model_revision: &'a str,
    pub language: &'a str,
    pub at: &'a str,
}

/// What a start-up sweep found and repaired.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReconcileReport {
    /// Recordings the previous process left mid-capture: sealed and played, but
    /// no longer growing.
    pub interrupted_recordings: usize,
    /// Rows whose audio is gone.
    pub missing_audio: usize,
    /// Transcript jobs that were queued or running when the process died.
    pub interrupted_jobs: usize,
}

/// Open meeting database handle.
pub struct Store {
    connection: Connection,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        Self::prepare(Connection::open(path)?)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::prepare(Connection::open_in_memory()?)
    }

    fn prepare(connection: Connection) -> Result<Self> {
        connection.pragma_update(None, "journal_mode", "WAL")?;
        connection.pragma_update(None, "foreign_keys", "ON")?;
        // The UI polls and the transcriber writes; without a busy timeout a
        // read landing during a publish would fail instantly instead of waiting
        // the few milliseconds the write takes.
        connection.busy_timeout(std::time::Duration::from_secs(5))?;
        let mut store = Self { connection };
        store.migrate()?;
        Ok(store)
    }

    /// Apply migrations up to [`SCHEMA_VERSION`].
    ///
    /// Versioned through `PRAGMA user_version`, so a database written by an
    /// older build is upgraded in place and one written by a newer build is
    /// refused rather than half-read.
    fn migrate(&mut self) -> Result<()> {
        let current: i64 = self
            .connection
            .query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if current > SCHEMA_VERSION {
            return Err(Error::Storage(format!(
                "the meeting database was written by a newer version (schema {current}, this build reads {SCHEMA_VERSION})"
            )));
        }
        if current == SCHEMA_VERSION {
            return Ok(());
        }
        let transaction = self.connection.transaction()?;
        if current < 1 {
            transaction.execute_batch(
                "CREATE TABLE IF NOT EXISTS meetings (
                    id TEXT PRIMARY KEY,
                    title TEXT NOT NULL,
                    source TEXT NOT NULL,
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL,
                    duration_ms INTEGER NOT NULL DEFAULT 0,
                    audio_state TEXT NOT NULL,
                    audio_rel_path TEXT NOT NULL DEFAULT '',
                    active_transcript_version INTEGER NOT NULL DEFAULT 0,
                    last_error_code TEXT NOT NULL DEFAULT '',
                    recording_mode TEXT NOT NULL DEFAULT '',
                    input_device TEXT NOT NULL DEFAULT '',
                    output_device TEXT NOT NULL DEFAULT '',
                    cleanup_state TEXT NOT NULL DEFAULT ''
                );
                CREATE INDEX IF NOT EXISTS meetings_order ON meetings (created_at DESC, id DESC);

                CREATE TABLE IF NOT EXISTS transcript_jobs (
                    job_id TEXT PRIMARY KEY,
                    meeting_id TEXT NOT NULL,
                    model_id TEXT NOT NULL,
                    model_revision TEXT NOT NULL DEFAULT '',
                    language TEXT NOT NULL,
                    status TEXT NOT NULL,
                    progress INTEGER NOT NULL DEFAULT -1,
                    error_code TEXT NOT NULL DEFAULT '',
                    version INTEGER NOT NULL DEFAULT 0,
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL,
                    FOREIGN KEY (meeting_id) REFERENCES meetings (id) ON DELETE CASCADE
                );
                CREATE INDEX IF NOT EXISTS transcript_jobs_meeting
                    ON transcript_jobs (meeting_id, created_at DESC);
                -- One active job per meeting: the page offers one button, and a
                -- second job would race the first over the same audio.
                CREATE UNIQUE INDEX IF NOT EXISTS transcript_jobs_active
                    ON transcript_jobs (meeting_id)
                    WHERE status IN ('queued', 'running');

                CREATE TABLE IF NOT EXISTS transcripts (
                    meeting_id TEXT NOT NULL,
                    version INTEGER NOT NULL,
                    model TEXT NOT NULL,
                    language TEXT NOT NULL,
                    created_at TEXT NOT NULL,
                    duration_ms INTEGER NOT NULL DEFAULT 0,
                    PRIMARY KEY (meeting_id, version),
                    FOREIGN KEY (meeting_id) REFERENCES meetings (id) ON DELETE CASCADE
                );

                CREATE TABLE IF NOT EXISTS transcript_segments (
                    meeting_id TEXT NOT NULL,
                    version INTEGER NOT NULL,
                    seq INTEGER NOT NULL,
                    segment_id TEXT NOT NULL,
                    start_ms INTEGER NOT NULL,
                    end_ms INTEGER NOT NULL,
                    text TEXT NOT NULL,
                    PRIMARY KEY (meeting_id, version, seq),
                    FOREIGN KEY (meeting_id, version)
                        REFERENCES transcripts (meeting_id, version) ON DELETE CASCADE
                );",
            )?;
        }
        if current < 2 {
            transaction.execute_batch(
                "CREATE TABLE IF NOT EXISTS meeting_settings (
                    key TEXT PRIMARY KEY,
                    value TEXT NOT NULL
                 );",
            )?;
        }
        transaction.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        transaction.commit()?;
        Ok(())
    }

    // ----------------------------------------------------------------- create

    /// Insert one meeting row.
    ///
    /// The audio path is derived here, not accepted from the caller: a meeting's
    /// audio always lives at `items/<id>/audio.wav`.
    pub fn create(&mut self, draft: &NewMeeting<'_>) -> Result<Meeting> {
        if !model::valid_id(draft.id) {
            return Err(Error::InvalidId(draft.id.to_string()));
        }
        let title = model::clean_title(draft.title, "");
        self.connection.execute(
            "INSERT INTO meetings (
                id, title, source, created_at, updated_at, duration_ms, audio_state,
                audio_rel_path, active_transcript_version, last_error_code,
                recording_mode, input_device, output_device)
             VALUES (?1, ?2, ?3, ?4, ?4, ?5, ?6, ?7, 0, '', ?8, ?9, ?10)",
            params![
                draft.id,
                title,
                draft.source,
                draft.at,
                draft.duration_ms,
                draft.audio_state,
                super::layout::AUDIO_FILE,
                draft.recording_mode,
                draft.input_device,
                draft.output_device,
            ],
        )?;
        self.meeting(draft.id)
    }

    // --------------------------------------------------------------- settings

    /// One stored setting, or `None` when it has never been written.
    /// Every setting whose key starts with `prefix`, as `(key, value)`.
    pub fn settings_with_prefix(&self, prefix: &str) -> Result<Vec<(String, String)>> {
        let mut statement = self.connection.prepare(
            "SELECT key, value FROM meeting_settings WHERE key LIKE ?1 ORDER BY key ASC",
        )?;
        let rows = statement.query_map(params![format!("{prefix}%")], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn setting(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .connection
            .query_row(
                "SELECT value FROM meeting_settings WHERE key = ?1",
                params![key],
                |row| row.get::<_, String>(0),
            )
            .optional()?)
    }

    /// Write one setting, replacing what was there.
    pub fn set_setting(&mut self, key: &str, value: &str) -> Result<()> {
        self.connection.execute(
            "INSERT INTO meeting_settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    // ------------------------------------------------------------------- read

    /// One meeting, or [`Error::NotFound`].
    pub fn meeting(&self, id: &str) -> Result<Meeting> {
        if !model::valid_id(id) {
            return Err(Error::InvalidId(id.to_string()));
        }
        self.connection
            .query_row(
                "SELECT id, title, source, created_at, updated_at, duration_ms, audio_state,
                        audio_rel_path, active_transcript_version, last_error_code,
                        recording_mode, input_device, output_device
                 FROM meetings WHERE id = ?1",
                params![id],
                read_meeting,
            )
            .optional()?
            .ok_or_else(|| Error::NotFound(id.to_string()))
    }

    /// Newest first, without transcript text.
    ///
    /// `limit` is clamped: the page asks for 50 and a stray caller cannot ask
    /// for the whole table through one IPC round trip.
    pub fn list(&self, limit: i64, offset: i64) -> Result<Vec<Meeting>> {
        let limit = limit.clamp(1, 200);
        let offset = offset.max(0);
        let mut statement = self.connection.prepare(
            "SELECT id, title, source, created_at, updated_at, duration_ms, audio_state,
                    audio_rel_path, active_transcript_version, last_error_code,
                    recording_mode, input_device, output_device
             FROM meetings
             WHERE cleanup_state = ''
             ORDER BY created_at DESC, id DESC
             LIMIT ?1 OFFSET ?2",
        )?;
        let rows = statement.query_map(params![limit, offset], read_meeting)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// How many meetings are listed.
    pub fn count(&self) -> Result<i64> {
        Ok(self.connection.query_row(
            "SELECT COUNT(*) FROM meetings WHERE cleanup_state = ''",
            [],
            |row| row.get(0),
        )?)
    }

    // ---------------------------------------------------------------- updates

    pub fn rename(&mut self, id: &str, title: &str, at: &str) -> Result<Meeting> {
        let clean = model::clean_title(title, "");
        let changed = self.connection.execute(
            "UPDATE meetings SET title = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, clean, at],
        )?;
        if changed == 0 {
            return Err(Error::NotFound(id.to_string()));
        }
        self.meeting(id)
    }

    /// Record the sealed length once the file is published.
    pub fn set_duration(&mut self, id: &str, duration_ms: i64, at: &str) -> Result<()> {
        self.connection.execute(
            "UPDATE meetings SET duration_ms = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, duration_ms.max(0), at],
        )?;
        Ok(())
    }

    /// Move the audio through its lifecycle.
    ///
    /// `error` is a stable code, never a sentence: the page owns the wording, and
    /// a message written here would be frozen in one language.
    pub fn set_audio_state(
        &mut self,
        id: &str,
        state: &str,
        error: &str,
        at: &str,
    ) -> Result<Meeting> {
        let changed = self.connection.execute(
            "UPDATE meetings
                SET audio_state = ?2, last_error_code = ?3, updated_at = ?4
              WHERE id = ?1",
            params![id, state, error, at],
        )?;
        if changed == 0 {
            return Err(Error::NotFound(id.to_string()));
        }
        self.meeting(id)
    }

    /// Point the meeting at the transcript the page should show.
    pub fn set_active_transcript(&mut self, id: &str, version: i64, at: &str) -> Result<()> {
        self.connection.execute(
            "UPDATE meetings SET active_transcript_version = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, version, at],
        )?;
        Ok(())
    }

    /// Bump `updated_at` — used when a job starts so the list shows activity.
    pub fn touch(&mut self, id: &str, at: &str) -> Result<()> {
        self.connection.execute(
            "UPDATE meetings SET updated_at = ?2 WHERE id = ?1",
            params![id, at],
        )?;
        Ok(())
    }

    // ---------------------------------------------------------------- delete

    /// Mark a meeting for deletion, refusing while it is still in use.
    ///
    /// Marking first means a filesystem failure leaves a retryable entry rather
    /// than a row whose files are half gone. An active recording or job is a
    /// conflict: the user must stop it first, which is what the page tells them.
    pub fn mark_cleanup(&mut self, id: &str, at: &str) -> Result<()> {
        let meeting = self.meeting(id)?;
        if meeting.is_capturing() {
            return Err(Error::conflict(
                codes::BUSY,
                "stop the recording before deleting it",
            ));
        }
        if let Some(job) = self.active_job(id)? {
            return Err(Error::conflict(
                codes::JOB_BUSY,
                format!("transcription {} is still running", job.job_id),
            ));
        }
        self.connection.execute(
            "UPDATE meetings SET cleanup_state = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, CLEANUP_PENDING, at],
        )?;
        Ok(())
    }

    /// Ids waiting for their files to be removed.
    pub fn pending_cleanup(&self) -> Result<Vec<String>> {
        let mut statement = self
            .connection
            .prepare("SELECT id FROM meetings WHERE cleanup_state = ?1")?;
        let rows = statement.query_map(params![CLEANUP_PENDING], |row| row.get(0))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Whether this meeting is waiting for cleanup (and must not be attached to
    /// a chat or played).
    pub fn is_pending_cleanup(&self, id: &str) -> Result<bool> {
        let state: Option<String> = self
            .connection
            .query_row(
                "SELECT cleanup_state FROM meetings WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(state.as_deref() == Some(CLEANUP_PENDING))
    }

    /// Remove the row after its files are gone.
    ///
    /// Cascades to jobs, transcripts and segments, so no orphan can be attached
    /// to a chat later.
    pub fn purge(&mut self, id: &str) -> Result<()> {
        self.connection
            .execute("DELETE FROM meetings WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// Finish the deletions whose files can now be removed.
    ///
    /// Called at start-up and after a delete. A row is dropped only once its
    /// folder is gone, so a file locked by another process (a player, an
    /// antivirus scan) leaves a retryable entry rather than a row whose files
    /// are half deleted. One failure does not stop the rest.
    pub fn sweep_cleanup(&mut self, layout: &MeetingLayout) -> Result<usize> {
        let mut removed = 0;
        let mut failed: Option<Error> = None;
        for id in self.pending_cleanup()? {
            let outcome = layout.remove_item(&id).and_then(|()| self.purge(&id));
            match outcome {
                Ok(()) => removed += 1,
                Err(error) => failed = Some(error),
            }
        }
        match failed {
            Some(error) => Err(error),
            None => Ok(removed),
        }
    }

    // ------------------------------------------------------------------ jobs

    pub fn enqueue_job(&mut self, draft: &NewJob<'_>) -> Result<TranscriptJob> {
        if !model::valid_job_id(draft.job_id) {
            return Err(Error::InvalidId(draft.job_id.to_string()));
        }
        // The meeting must exist and be playable; a job for a row without audio
        // can only fail later, and the page would show progress for nothing.
        let meeting = self.meeting(draft.meeting_id)?;
        if !meeting.is_playable() {
            return Err(Error::conflict(
                codes::INVALID_AUDIO,
                "this meeting has no playable audio",
            ));
        }
        if self.active_job(draft.meeting_id)?.is_some() {
            return Err(Error::conflict(
                codes::JOB_BUSY,
                "this meeting already has a transcription in flight",
            ));
        }
        self.connection.execute(
            "INSERT INTO transcript_jobs (
                job_id, meeting_id, model_id, model_revision, language, status,
                progress, error_code, version, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, -1, '', 0, ?7, ?7)",
            params![
                draft.job_id,
                draft.meeting_id,
                draft.model_id,
                draft.model_revision,
                draft.language,
                JOB_QUEUED,
                draft.at,
            ],
        )?;
        self.job(draft.job_id)
    }

    pub fn job(&self, job_id: &str) -> Result<TranscriptJob> {
        self.connection
            .query_row(
                "SELECT job_id, meeting_id, model_id, model_revision, language, status,
                        progress, error_code, version, created_at, updated_at
                 FROM transcript_jobs WHERE job_id = ?1",
                params![job_id],
                read_job,
            )
            .optional()?
            .ok_or_else(|| Error::NotFound(job_id.to_string()))
    }

    /// The queued or running job for a meeting, if any.
    pub fn active_job(&self, meeting_id: &str) -> Result<Option<TranscriptJob>> {
        Ok(self
            .connection
            .query_row(
                "SELECT job_id, meeting_id, model_id, model_revision, language, status,
                        progress, error_code, version, created_at, updated_at
                 FROM transcript_jobs
                 WHERE meeting_id = ?1 AND status IN ('queued', 'running')
                 ORDER BY created_at DESC LIMIT 1",
                params![meeting_id],
                read_job,
            )
            .optional()?)
    }

    /// Newest job for a meeting, whatever its state.
    pub fn latest_job(&self, meeting_id: &str) -> Result<Option<TranscriptJob>> {
        Ok(self
            .connection
            .query_row(
                "SELECT job_id, meeting_id, model_id, model_revision, language, status,
                        progress, error_code, version, created_at, updated_at
                 FROM transcript_jobs
                 WHERE meeting_id = ?1
                 ORDER BY created_at DESC LIMIT 1",
                params![meeting_id],
                read_job,
            )
            .optional()?)
    }

    /// Any queued or running job, whichever meeting it belongs to.
    ///
    /// One transcription runs for the whole app: the engine is CPU-bound and a
    /// second one only competes with the recorder and the UI for the same four
    /// cores. The page shows the busy code instead of a job that never starts.
    pub fn any_active_job(&self) -> Result<Option<TranscriptJob>> {
        Ok(self
            .connection
            .query_row(
                "SELECT job_id, meeting_id, model_id, model_revision, language, status,
                        progress, error_code, version, created_at, updated_at
                 FROM transcript_jobs
                 WHERE status IN ('queued', 'running')
                 ORDER BY created_at ASC LIMIT 1",
                [],
                read_job,
            )
            .optional()?)
    }

    /// Claim the oldest queued job.
    ///
    /// One transcription runs at a time for the whole app: the engine is
    /// CPU-bound, and a second one would only slow the first while competing
    /// with the recorder for cycles. The `UPDATE ... WHERE status = 'queued'`
    /// is the claim — two callers cannot both win.
    pub fn claim_next_job(&mut self, at: &str) -> Result<Option<TranscriptJob>> {
        let candidate: Option<String> = self
            .connection
            .query_row(
                "SELECT job_id FROM transcript_jobs
                 WHERE status = ?1
                 ORDER BY created_at ASC, job_id ASC LIMIT 1",
                params![JOB_QUEUED],
                |row| row.get(0),
            )
            .optional()?;
        let Some(job_id) = candidate else {
            return Ok(None);
        };
        let claimed = self.connection.execute(
            "UPDATE transcript_jobs SET status = ?2, updated_at = ?3
              WHERE job_id = ?1 AND status = ?4",
            params![job_id, JOB_RUNNING, at, JOB_QUEUED],
        )?;
        if claimed == 0 {
            return Ok(None);
        }
        self.job(&job_id).map(Some)
    }

    pub fn update_job(
        &mut self,
        job_id: &str,
        status: &str,
        progress: i64,
        error_code: &str,
        version: i64,
        at: &str,
    ) -> Result<()> {
        let updated = self.connection.execute(
            "UPDATE transcript_jobs
                SET status = ?2, progress = ?3, error_code = ?4, version = ?5, updated_at = ?6
              WHERE job_id = ?1",
            params![
                job_id,
                status,
                progress.clamp(-1, 100),
                error_code,
                version,
                at
            ],
        )?;
        // SQLite reports a no-op UPDATE as `Ok(0)`. Returning `Ok` here would let
        // the job thread believe a terminal state is on the row while the page
        // keeps polling a job that will never change.
        if updated == 0 {
            return Err(Error::NotFound(job_id.to_string()));
        }
        Ok(())
    }

    // ------------------------------------------------------------ transcripts

    /// Publish a transcript as the meeting's next version.
    ///
    /// The version number, the segments and the pointer all move in one
    /// transaction: a failure leaves the previous version active, which is what
    /// makes "retry keeps the old transcript" true rather than hopeful.
    pub fn publish_transcript(
        &mut self,
        meeting_id: &str,
        model_id: &str,
        language: &str,
        duration_ms: i64,
        segments: &[Segment],
        at: &str,
    ) -> Result<TranscriptHeader> {
        let meeting = self.meeting(meeting_id)?;
        if segments.is_empty() {
            return Err(Error::conflict(
                codes::INVALID_AUDIO,
                "the engine returned no segments",
            ));
        }
        let limit = if duration_ms > 0 {
            duration_ms
        } else {
            meeting.duration_ms
        };
        for segment in segments {
            if segment.start_ms < 0
                || segment.end_ms < segment.start_ms
                || (limit > 0 && segment.end_ms > limit)
            {
                return Err(Error::conflict(
                    codes::INVALID_AUDIO,
                    format!(
                        "segment {} is outside the audio ({}-{}ms of {}ms)",
                        segment.segment_id, segment.start_ms, segment.end_ms, limit
                    ),
                ));
            }
        }

        let transaction = self.connection.transaction()?;
        let next: i64 = transaction.query_row(
            "SELECT COALESCE(MAX(version), 0) + 1 FROM transcripts WHERE meeting_id = ?1",
            params![meeting_id],
            |row| row.get(0),
        )?;
        transaction.execute(
            "INSERT INTO transcripts (meeting_id, version, model, language, created_at, duration_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![meeting_id, next, model_id, language, at, limit.max(0)],
        )?;
        {
            let mut insert = transaction.prepare(
                "INSERT INTO transcript_segments
                    (meeting_id, version, seq, segment_id, start_ms, end_ms, text)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?;
            for (index, segment) in segments.iter().enumerate() {
                let id = if segment.segment_id.trim().is_empty() {
                    format!("seg-{:05}", index + 1)
                } else {
                    segment.segment_id.clone()
                };
                insert.execute(params![
                    meeting_id,
                    next,
                    index as i64,
                    id,
                    segment.start_ms,
                    segment.end_ms,
                    segment.text,
                ])?;
            }
        }
        transaction.execute(
            "UPDATE meetings
                SET active_transcript_version = ?2, updated_at = ?3,
                    duration_ms = CASE WHEN duration_ms > 0 THEN duration_ms ELSE ?4 END
              WHERE id = ?1",
            params![meeting_id, next, at, limit.max(0)],
        )?;
        transaction.commit()?;

        Ok(TranscriptHeader {
            meeting_id: meeting_id.to_string(),
            version: next,
            model: model_id.to_string(),
            language: language.to_string(),
            created_at: at.to_string(),
        })
    }

    /// Header of one published version.
    pub fn transcript_header(&self, meeting_id: &str, version: i64) -> Result<TranscriptHeader> {
        self.connection
            .query_row(
                "SELECT meeting_id, version, model, language, created_at
                 FROM transcripts WHERE meeting_id = ?1 AND version = ?2",
                params![meeting_id, version],
                |row| {
                    Ok(TranscriptHeader {
                        meeting_id: row.get(0)?,
                        version: row.get(1)?,
                        model: row.get(2)?,
                        language: row.get(3)?,
                        created_at: row.get(4)?,
                    })
                },
            )
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("{meeting_id} v{version}")))
    }

    /// Versions published for a meeting, newest first.
    pub fn transcript_versions(&self, meeting_id: &str) -> Result<Vec<TranscriptHeader>> {
        let mut statement = self.connection.prepare(
            "SELECT meeting_id, version, model, language, created_at
             FROM transcripts WHERE meeting_id = ?1 ORDER BY version DESC",
        )?;
        let rows = statement.query_map(params![meeting_id], |row| {
            Ok(TranscriptHeader {
                meeting_id: row.get(0)?,
                version: row.get(1)?,
                model: row.get(2)?,
                language: row.get(3)?,
                created_at: row.get(4)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// One page of segments, in order.
    ///
    /// Paged because a two-hour meeting is thousands of lines and the detail
    /// page only draws what is on screen.
    pub fn segments(
        &self,
        meeting_id: &str,
        version: i64,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<Segment>> {
        let limit = limit.clamp(1, 2000);
        let mut statement = self.connection.prepare(
            "SELECT segment_id, start_ms, end_ms, text
             FROM transcript_segments
             WHERE meeting_id = ?1 AND version = ?2
             ORDER BY seq ASC LIMIT ?3 OFFSET ?4",
        )?;
        let rows =
            statement.query_map(params![meeting_id, version, limit, offset.max(0)], |row| {
                Ok(Segment {
                    segment_id: row.get(0)?,
                    start_ms: row.get(1)?,
                    end_ms: row.get(2)?,
                    text: row.get(3)?,
                })
            })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// One segment, by id.
    ///
    /// A bulk delete asks for a known set of rows; reading the whole page and
    /// filtering it would also work, but the page is capped at 2000 rows and a
    /// long meeting can exceed that.
    pub fn segment(&self, meeting_id: &str, version: i64, segment_id: &str) -> Result<Option<Segment>> {
        let mut statement = self.connection.prepare(
            "SELECT segment_id, start_ms, end_ms, text
             FROM transcript_segments
             WHERE meeting_id = ?1 AND version = ?2 AND segment_id = ?3",
        )?;
        let mut rows = statement.query_map(params![meeting_id, version, segment_id], |row| {
            Ok(Segment {
                segment_id: row.get(0)?,
                start_ms: row.get(1)?,
                end_ms: row.get(2)?,
                text: row.get(3)?,
            })
        })?;
        match rows.next() {
            Some(row) => Ok(Some(row?)),
            None => Ok(None),
        }
    }

    /// Remove one segment from a version.
    pub fn delete_segment(&self, meeting_id: &str, version: i64, segment_id: &str) -> Result<()> {
        self.connection.execute(
            "DELETE FROM transcript_segments
             WHERE meeting_id = ?1 AND version = ?2 AND segment_id = ?3",
            params![meeting_id, version, segment_id],
        )?;
        Ok(())
    }

    /// Replace the text of one segment: what deleting a selection leaves behind.
    pub fn set_segment_text(
        &self,
        meeting_id: &str,
        version: i64,
        segment_id: &str,
        text: &str,
    ) -> Result<()> {
        if text.trim().is_empty() {
            return self.delete_segment(meeting_id, version, segment_id);
        }
        self.connection.execute(
            "UPDATE transcript_segments SET text = ?4
             WHERE meeting_id = ?1 AND version = ?2 AND segment_id = ?3",
            params![meeting_id, version, segment_id, text],
        )?;
        Ok(())
    }

    /// How many segments a version has.
    pub fn segment_count(&self, meeting_id: &str, version: i64) -> Result<i64> {
        Ok(self.connection.query_row(
            "SELECT COUNT(*) FROM transcript_segments WHERE meeting_id = ?1 AND version = ?2",
            params![meeting_id, version],
            |row| row.get(0),
        )?)
    }

    // --------------------------------------------------------------- recovery

    /// Repair what the previous process left behind.
    ///
    /// Only rows this build can explain are touched. A recording that was in
    /// flight becomes `interrupted` when its bytes can be made playable and
    /// `missing` when they cannot; either way the user sees why instead of a
    /// spinner that never stops. Jobs the process was running become
    /// `interrupted` so the page offers "retry" rather than a progress bar at
    /// 40 %.
    pub fn reconcile(&mut self, layout: &MeetingLayout, at: &str) -> Result<ReconcileReport> {
        let mut report = ReconcileReport::default();
        // One read of the live rows: the capture pass and the leftover sweep
        // must classify the same snapshot rather than two queries taken at
        // different moments.
        let mut capturing: Vec<String> = Vec::new();
        let mut settled: Vec<(String, String)> = Vec::new();
        {
            let mut statement = self
                .connection
                .prepare("SELECT id, audio_state FROM meetings WHERE cleanup_state = ''")?;
            let rows = statement.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?;
            for row in rows {
                let (id, state) = row?;
                if state == AUDIO_RECORDING {
                    capturing.push(id);
                } else {
                    settled.push((id, state));
                }
            }
        }
        for id in capturing {
            let audio = layout.audio(&id)?;
            if audio.exists() {
                // The crash happened after the rename: the file is final and
                // only its length has to be read back.
                match probe_wav(&audio) {
                    Ok(probe) => {
                        self.set_audio_state(&id, AUDIO_INTERRUPTED, "", at)?;
                        self.set_duration(&id, probe.duration_ms, at)?;
                        report.interrupted_recordings += 1;
                    }
                    Err(_) => {
                        self.set_audio_state(&id, AUDIO_MISSING, codes::INVALID_AUDIO, at)?;
                        report.missing_audio += 1;
                    }
                }
                continue;
            }
            // The crash happened before it, so only the in-flight file is
            // left. It carries the capture that would otherwise be lost.
            match Self::recover_capture(layout, &id) {
                Some(duration_ms) => {
                    self.set_audio_state(&id, AUDIO_INTERRUPTED, "", at)?;
                    self.set_duration(&id, duration_ms, at)?;
                    report.interrupted_recordings += 1;
                }
                None => {
                    self.set_audio_state(&id, AUDIO_MISSING, codes::INVALID_AUDIO, at)?;
                    report.missing_audio += 1;
                }
            }
        }

        // A row that failed to recover once — a locked file, a drive that was
        // still spinning up — keeps its in-flight file and gets another chance
        // here, instead of being swept away by the pass below.
        let mut retried: Vec<(String, String)> = Vec::new();
        for (id, state) in settled {
            if (state == AUDIO_MISSING || state == AUDIO_RECOVERABLE)
                && !layout.audio(&id)?.exists()
                && layout.partial_audio(&id)?.exists()
            {
                if let Some(duration_ms) = Self::recover_capture(layout, &id) {
                    self.set_audio_state(&id, AUDIO_INTERRUPTED, "", at)?;
                    self.set_duration(&id, duration_ms, at)?;
                    report.interrupted_recordings += 1;
                    continue;
                }
            }
            retried.push((id, state));
        }
        let settled = retried;

        // A leftover in the in-flight name next to audio that is already
        // published belongs to no reader: an import copy that failed, a publish
        // that never renamed. It is never listed as playable on its own, so it
        // is removed instead of being left to accumulate. A failure to delete
        // one (a locked file, a vanished folder) must not stop the rest.
        for (id, _) in &settled {
            if layout.audio(id)?.exists()
                && let Ok(partial) = layout.partial_audio(id)
            {
                let _ = std::fs::remove_file(&partial);
            }
        }

        // A published meeting whose file vanished (a user cleaned the folder, a
        // removable drive went away) must not keep offering playback.
        for (id, state) in &settled {
            if state != AUDIO_READY && state != AUDIO_INTERRUPTED && state != AUDIO_RECOVERABLE {
                continue;
            }
            if !layout.audio(id)?.exists() {
                self.set_audio_state(id, AUDIO_MISSING, codes::INVALID_AUDIO, at)?;
                report.missing_audio += 1;
            }
        }

        report.interrupted_jobs = self.connection.execute(
            "UPDATE transcript_jobs
                SET status = ?1, error_code = ?2, updated_at = ?3
              WHERE status IN (?4, ?5)",
            params![
                JOB_INTERRUPTED,
                codes::STORAGE_UNAVAILABLE,
                at,
                JOB_QUEUED,
                JOB_RUNNING
            ],
        )?;
        Ok(report)
    }

    /// Turn an in-flight capture into the meeting's published audio.
    ///
    /// The header is only refreshed every few seconds, so a process killed
    /// mid-interval leaves one that declares fewer bytes than the file holds —
    /// or, right after `create`, none at all. Rewriting it from the real length
    /// is what makes the tail of the capture playable instead of silently
    /// dropped.
    ///
    /// `None` means the file cannot be played: shorter than a header, not a
    /// WAV, no complete frame behind it, or the publish failed. The file is
    /// deliberately left in place in that case — it is the only copy of what
    /// was captured, and a support session may still be able to read it.
    fn recover_capture(layout: &MeetingLayout, id: &str) -> Option<i64> {
        let partial = layout.partial_audio(id).ok()?;
        if !partial.exists() {
            return None;
        }
        let data_bytes = WavSink::repair(&partial).ok()?;
        if data_bytes == 0 {
            return None;
        }
        let probe = probe_wav(&partial).ok()?;
        // Publish only after the probe agrees: a row must never claim audio the
        // player would refuse to open.
        layout.publish_audio(id).ok()?;
        Some(probe.duration_ms)
    }
}

fn read_meeting(row: &rusqlite::Row<'_>) -> rusqlite::Result<Meeting> {
    Ok(Meeting {
        id: row.get(0)?,
        title: row.get(1)?,
        source: row.get(2)?,
        created_at: row.get(3)?,
        updated_at: row.get(4)?,
        duration_ms: row.get(5)?,
        audio_state: row.get(6)?,
        audio_rel_path: row.get(7)?,
        active_transcript_version: row.get(8)?,
        last_error_code: row.get(9)?,
        recording_mode: row.get(10)?,
        input_device: row.get(11)?,
        output_device: row.get(12)?,
    })
}

fn read_job(row: &rusqlite::Row<'_>) -> rusqlite::Result<TranscriptJob> {
    Ok(TranscriptJob {
        job_id: row.get(0)?,
        meeting_id: row.get(1)?,
        model_id: row.get(2)?,
        model_revision: row.get(3)?,
        language: row.get(4)?,
        status: row.get(5)?,
        progress: row.get(6)?,
        error_code: row.get(7)?,
        version: row.get(8)?,
        created_at: row.get(9)?,
        updated_at: row.get(10)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meetings::model::{
        AUDIO_FAILED, AUDIO_READY, AUDIO_RECORDING, JOB_CANCELED, JOB_FAILED, JOB_SUCCEEDED,
        MODE_DUAL, SOURCE_RECORDED,
    };
    use std::path::PathBuf;

    const AT: &str = "2026-12-09T02:00:00Z";

    fn temp_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "anvil-meetings-store-{tag}-{}-{}",
            std::process::id(),
            model::new_id()
        ));
        std::fs::create_dir_all(&root).expect("temp root");
        root
    }

    fn recorded(store: &mut Store, id: &str, state: &str) -> Meeting {
        store
            .create(&NewMeeting {
                id,
                title: "周会",
                source: SOURCE_RECORDED,
                duration_ms: 0,
                audio_state: state,
                recording_mode: MODE_DUAL,
                input_device: "mic",
                output_device: "speaker",
                at: AT,
            })
            .expect("create")
    }

    fn wav(samples: u32) -> Vec<u8> {
        let data_len = samples * 2;
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_len).to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16_u32.to_le_bytes());
        out.extend_from_slice(&1_u16.to_le_bytes());
        out.extend_from_slice(&1_u16.to_le_bytes());
        out.extend_from_slice(&16_000_u32.to_le_bytes());
        out.extend_from_slice(&32_000_u32.to_le_bytes());
        out.extend_from_slice(&2_u16.to_le_bytes());
        out.extend_from_slice(&16_u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_len.to_le_bytes());
        out.extend(std::iter::repeat_n(0_u8, data_len as usize));
        out
    }

    /// Write a capture the way a killed process leaves one: the header was
    /// written by `create` and never refreshed, so it declares zero bytes while
    /// the frames behind it are already on disk.
    fn crashed_partial(layout: &MeetingLayout, id: &str, frames: usize) {
        layout.ensure_item(id).expect("item dir");
        let partial = layout.partial_audio(id).expect("partial");
        let mut sink = WavSink::create(&partial, 2, 16_000).expect("create");
        if frames > 0 {
            // Stereo: two samples per frame.
            sink.write(&vec![1_i16; frames * 2]).expect("write");
        }
        // Dropped rather than finished: no seal runs, exactly like a crash.
    }

    #[test]
    fn a_created_meeting_reads_back_unchanged() {
        let mut store = Store::open_in_memory().expect("store");
        let id = model::new_id();
        let created = recorded(&mut store, &id, AUDIO_RECORDING);
        assert_eq!(created.id, id);
        assert_eq!(created.title, "周会");
        assert_eq!(created.audio_rel_path, "audio.wav");
        assert_eq!(created.active_transcript_version, 0);
        assert_eq!(store.meeting(&id).expect("read").source, SOURCE_RECORDED);
        assert_eq!(store.count().expect("count"), 1);
    }

    #[test]
    fn an_unknown_or_forged_id_is_refused() {
        let store = Store::open_in_memory().expect("store");
        assert!(matches!(
            store.meeting("mtg-0000000000000-0000"),
            Err(Error::NotFound(_))
        ));
        assert!(matches!(
            store.meeting("../../etc/passwd"),
            Err(Error::InvalidId(_))
        ));
    }

    #[test]
    fn listing_is_newest_first_and_hides_pending_cleanup() {
        let mut store = Store::open_in_memory().expect("store");
        let first = model::new_id();
        recorded(&mut store, &first, AUDIO_READY);
        let second = model::new_id();
        recorded(&mut store, &second, AUDIO_READY);
        store
            .rename(&second, "第二场", "2026-12-09T03:00:00Z")
            .expect("rename");

        let listed = store.list(50, 0).expect("list");
        assert_eq!(listed.len(), 2);
        assert!(listed.iter().any(|m| m.id == first));
        assert!(listed.iter().any(|m| m.id == second));

        store.mark_cleanup(&first, AT).expect("mark");
        let listed = store.list(50, 0).expect("list");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, second);
    }

    #[test]
    fn a_recording_cannot_be_deleted_while_it_is_capturing() {
        let mut store = Store::open_in_memory().expect("store");
        let id = model::new_id();
        recorded(&mut store, &id, AUDIO_RECORDING);
        assert!(matches!(
            store.mark_cleanup(&id, AT),
            Err(Error::Conflict { .. })
        ));
        store
            .set_audio_state(&id, AUDIO_READY, "", AT)
            .expect("ready");
        store.mark_cleanup(&id, AT).expect("mark");
        assert!(store.is_pending_cleanup(&id).expect("check"));
    }

    #[test]
    fn a_meeting_with_a_running_job_cannot_be_deleted() {
        let mut store = Store::open_in_memory().expect("store");
        let id = model::new_id();
        recorded(&mut store, &id, AUDIO_READY);
        store
            .enqueue_job(&NewJob {
                job_id: &model::new_job_id(),
                meeting_id: &id,
                model_id: "whisper-small",
                model_revision: "abc",
                language: "auto",
                at: AT,
            })
            .expect("enqueue");
        assert!(matches!(
            store.mark_cleanup(&id, AT),
            Err(Error::Conflict { .. })
        ));
    }

    #[test]
    fn one_active_job_per_meeting() {
        let mut store = Store::open_in_memory().expect("store");
        let id = model::new_id();
        recorded(&mut store, &id, AUDIO_READY);
        let job = model::new_job_id();
        store
            .enqueue_job(&NewJob {
                job_id: &job,
                meeting_id: &id,
                model_id: "whisper-small",
                model_revision: "",
                language: "zh",
                at: AT,
            })
            .expect("first");
        let refused = store.enqueue_job(&NewJob {
            job_id: &model::new_job_id(),
            meeting_id: &id,
            model_id: "whisper-small",
            model_revision: "",
            language: "zh",
            at: AT,
        });
        assert!(
            matches!(refused, Err(Error::Conflict { ref code, .. }) if code == codes::JOB_BUSY)
        );
        assert_eq!(
            store.active_job(&id).expect("active").expect("some").job_id,
            job
        );
    }

    #[test]
    fn a_job_is_claimed_once() {
        let mut store = Store::open_in_memory().expect("store");
        let id = model::new_id();
        recorded(&mut store, &id, AUDIO_READY);
        let job = model::new_job_id();
        store
            .enqueue_job(&NewJob {
                job_id: &job,
                meeting_id: &id,
                model_id: "whisper-small",
                model_revision: "",
                language: "auto",
                at: AT,
            })
            .expect("enqueue");
        let claimed = store.claim_next_job(AT).expect("claim").expect("some");
        assert_eq!(claimed.job_id, job);
        assert_eq!(claimed.status, JOB_RUNNING);
        // The queue is empty now: the second claim has nothing to take.
        assert!(store.claim_next_job(AT).expect("claim").is_none());
    }

    /// A bulk delete asks for rows by id, and a long meeting has more rows than
    /// one page holds — so the lookup must not be "read the page, then filter".
    #[test]
    fn a_segment_is_readable_by_id_and_several_can_be_removed() {
        let mut store = Store::open_in_memory().expect("store");
        let id = model::new_id();
        recorded(&mut store, &id, AUDIO_READY);
        store.set_duration(&id, 60_000, AT).expect("duration");
        let segments: Vec<Segment> = (0..3)
            .map(|index| Segment {
                segment_id: String::new(),
                start_ms: index * 2_000,
                end_ms: (index + 1) * 2_000,
                text: format!("第{}段", index + 1),
            })
            .collect();
        store
            .publish_transcript(&id, "whisper-small", "zh", 60_000, &segments, AT)
            .expect("publish");

        let found = store
            .segment(&id, 1, "seg-00002")
            .expect("by id")
            .expect("present");
        assert_eq!(found.text, "第2段");
        assert_eq!((found.start_ms, found.end_ms), (2_000, 4_000));
        assert!(store.segment(&id, 1, "seg-99999").expect("by id").is_none());

        store.delete_segment(&id, 1, "seg-00001").expect("delete 1");
        store.delete_segment(&id, 1, "seg-00003").expect("delete 3");
        assert_eq!(store.segment_count(&id, 1).expect("count"), 1);
        assert_eq!(
            store.segments(&id, 1, 10, 0).expect("left")[0].text,
            "第2段"
        );

        // A second version is separate: deleting from one must not touch the other.
        store
            .publish_transcript(&id, "whisper-small", "zh", 60_000, &segments, AT)
            .expect("publish v2");
        assert_eq!(store.segment_count(&id, 1).expect("v1"), 1);
        assert_eq!(store.segment_count(&id, 2).expect("v2"), 3);
    }

    #[test]
    fn publishing_creates_versions_and_moves_the_pointer() {
        let mut store = Store::open_in_memory().expect("store");
        let id = model::new_id();
        recorded(&mut store, &id, AUDIO_READY);
        store.set_duration(&id, 60_000, AT).expect("duration");

        let segments = vec![
            Segment {
                segment_id: String::new(),
                start_ms: 0,
                end_ms: 2_000,
                text: "第一段".into(),
            },
            Segment {
                segment_id: String::new(),
                start_ms: 2_000,
                end_ms: 5_000,
                text: "第二段".into(),
            },
        ];
        let first = store
            .publish_transcript(&id, "whisper-small", "zh", 60_000, &segments, AT)
            .expect("publish");
        assert_eq!(first.version, 1);
        assert_eq!(
            store
                .meeting(&id)
                .expect("meeting")
                .active_transcript_version,
            1
        );
        assert_eq!(store.segment_count(&id, 1).expect("count"), 2);
        // Blank ids are filled in, so the page always has a stable key.
        assert_eq!(
            store.segments(&id, 1, 10, 0).expect("segments")[0].segment_id,
            "seg-00001"
        );

        let second = store
            .publish_transcript(&id, "whisper-small", "en", 60_000, &segments, AT)
            .expect("publish again");
        assert_eq!(second.version, 2);
        let versions = store.transcript_versions(&id).expect("versions");
        assert_eq!(versions.len(), 2);
        assert_eq!(versions[0].version, 2);
        // The old version stays readable: a chat that was handed v1 keeps
        // working after a re-transcription.
        assert_eq!(store.segment_count(&id, 1).expect("count"), 2);
    }

    #[test]
    fn a_segment_outside_the_audio_is_refused_and_nothing_changes() {
        let mut store = Store::open_in_memory().expect("store");
        let id = model::new_id();
        recorded(&mut store, &id, AUDIO_READY);
        store.set_duration(&id, 5_000, AT).expect("duration");
        let bad = vec![Segment {
            segment_id: "s1".into(),
            start_ms: 1_000,
            end_ms: 9_000,
            text: "超出时长".into(),
        }];
        assert!(matches!(
            store.publish_transcript(&id, "whisper-small", "zh", 5_000, &bad, AT),
            Err(Error::Conflict { .. })
        ));
        assert_eq!(store.transcript_versions(&id).expect("versions").len(), 0);
        assert_eq!(
            store
                .meeting(&id)
                .expect("meeting")
                .active_transcript_version,
            0
        );
    }

    #[test]
    fn an_empty_transcript_is_not_published() {
        let mut store = Store::open_in_memory().expect("store");
        let id = model::new_id();
        recorded(&mut store, &id, AUDIO_READY);
        assert!(
            store
                .publish_transcript(&id, "m", "auto", 1_000, &[], AT)
                .is_err()
        );
    }

    #[test]
    fn recovery_seals_a_recording_the_crash_left_open() {
        let root = temp_root("recover");
        let layout = MeetingLayout::new(&root);
        layout.ensure().expect("layout");
        let mut store = Store::open_in_memory().expect("store");
        let id = model::new_id();
        recorded(&mut store, &id, AUDIO_RECORDING);
        std::fs::create_dir_all(layout.item_dir(&id).expect("dir")).expect("mkdir");
        std::fs::write(layout.audio(&id).expect("audio"), wav(16_000)).expect("write");

        let report = store.reconcile(&layout, AT).expect("reconcile");
        assert_eq!(report.interrupted_recordings, 1);
        let meeting = store.meeting(&id).expect("meeting");
        assert_eq!(meeting.audio_state, AUDIO_INTERRUPTED);
        assert_eq!(meeting.duration_ms, 1_000);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn recovery_marks_a_recording_without_bytes_as_missing() {
        let root = temp_root("missing");
        let layout = MeetingLayout::new(&root);
        layout.ensure().expect("layout");
        let mut store = Store::open_in_memory().expect("store");
        let id = model::new_id();
        recorded(&mut store, &id, AUDIO_RECORDING);

        let report = store.reconcile(&layout, AT).expect("reconcile");
        assert_eq!(report.missing_audio, 1);
        let meeting = store.meeting(&id).expect("meeting");
        assert_eq!(meeting.audio_state, AUDIO_MISSING);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_partial_recording_is_recovered_as_interrupted() {
        let root = temp_root("partial");
        let layout = MeetingLayout::new(&root);
        layout.ensure().expect("layout");
        let mut store = Store::open_in_memory().expect("store");
        let id = model::new_id();
        recorded(&mut store, &id, AUDIO_RECORDING);
        crashed_partial(&layout, &id, 16_000);

        let report = store.reconcile(&layout, AT).expect("reconcile");
        assert_eq!(report.interrupted_recordings, 1);
        assert_eq!(report.missing_audio, 0);
        let meeting = store.meeting(&id).expect("meeting");
        assert_eq!(meeting.audio_state, AUDIO_INTERRUPTED);
        assert_eq!(meeting.duration_ms, 1_000);
        assert!(meeting.last_error_code.is_empty());
        // The bytes are published, so the meeting is playable again instead of
        // pointing at a file that never existed.
        assert!(layout.audio(&id).expect("audio").exists());
        assert!(!layout.partial_audio(&id).expect("partial").exists());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn an_empty_partial_is_missing_not_ready() {
        let root = temp_root("partial-empty");
        let layout = MeetingLayout::new(&root);
        layout.ensure().expect("layout");
        let mut store = Store::open_in_memory().expect("store");
        let id = model::new_id();
        recorded(&mut store, &id, AUDIO_RECORDING);
        crashed_partial(&layout, &id, 0);

        let report = store.reconcile(&layout, AT).expect("reconcile");
        assert_eq!(report.missing_audio, 1);
        assert_eq!(report.interrupted_recordings, 0);
        let meeting = store.meeting(&id).expect("meeting");
        assert_eq!(meeting.audio_state, AUDIO_MISSING);
        assert_eq!(meeting.last_error_code, codes::INVALID_AUDIO);
        // A header with no frames behind it must not become playable audio.
        assert!(!layout.audio(&id).expect("audio").exists());
        // The header stays on disk this run: it is the evidence of what was
        // captured, and a support session may want it.
        assert!(layout.partial_audio(&id).expect("partial").exists());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_stray_partial_next_to_published_audio_is_removed() {
        let root = temp_root("partial-stray");
        let layout = MeetingLayout::new(&root);
        layout.ensure().expect("layout");
        let mut store = Store::open_in_memory().expect("store");
        let id = model::new_id();
        recorded(&mut store, &id, AUDIO_READY);
        layout.ensure_item(&id).expect("item dir");
        std::fs::write(layout.audio(&id).expect("audio"), wav(8_000)).expect("write");
        std::fs::write(layout.partial_audio(&id).expect("partial"), wav(16_000))
            .expect("write partial");

        let report = store.reconcile(&layout, AT).expect("reconcile");
        assert_eq!(report.interrupted_recordings, 0);
        assert_eq!(report.missing_audio, 0);
        let meeting = store.meeting(&id).expect("meeting");
        assert_eq!(meeting.audio_state, AUDIO_READY);
        assert!(layout.audio(&id).expect("audio").exists());
        assert!(!layout.partial_audio(&id).expect("partial").exists());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_partial_left_by_a_failed_recovery_is_retried() {
        // The first launch could not publish (a locked file, a drive that was
        // still waking up) and marked the row `missing`. The bytes are still
        // there, so the next launch must recover them instead of sweeping the
        // in-flight file away.
        let root = temp_root("retry-partial");
        let layout = MeetingLayout::new(&root);
        layout.ensure().expect("layout");
        let id = model::new_id();
        layout.ensure_item(&id).expect("item");
        crashed_partial(&layout, &id, 16_000);
        let mut store = Store::open(&layout.database()).expect("store");
        store
            .create(&NewMeeting {
                id: &id,
                title: "崩溃后重试",
                source: SOURCE_RECORDED,
                duration_ms: 0,
                audio_state: AUDIO_MISSING,
                recording_mode: MODE_DUAL,
                input_device: "",
                output_device: "",
                at: AT,
            })
            .expect("create");

        let report = store.reconcile(&layout, AT).expect("reconcile");
        assert_eq!(report.interrupted_recordings, 1);
        let meeting = store.meeting(&id).expect("meeting");
        assert_eq!(meeting.audio_state, AUDIO_INTERRUPTED);
        assert!(meeting.duration_ms >= 900, "{}", meeting.duration_ms);
        assert!(layout.audio(&id).expect("audio").exists());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_partial_next_to_missing_audio_is_kept_for_the_next_attempt() {
        // Nothing was recoverable this time: the in-flight file stays, so the
        // next launch gets another chance rather than the bytes disappearing.
        let root = temp_root("keep-partial");
        let layout = MeetingLayout::new(&root);
        layout.ensure().expect("layout");
        let id = model::new_id();
        layout.ensure_item(&id).expect("item");
        // A header and nothing behind it: not recoverable, but not to be swept
        // either, because the row has no published audio.
        std::fs::write(layout.partial_audio(&id).expect("partial"), [0_u8; 44]).expect("write");
        let mut store = Store::open(&layout.database()).expect("store");
        store
            .create(&NewMeeting {
                id: &id,
                title: "空片段",
                source: SOURCE_RECORDED,
                duration_ms: 0,
                audio_state: AUDIO_MISSING,
                recording_mode: MODE_DUAL,
                input_device: "",
                output_device: "",
                at: AT,
            })
            .expect("create");

        store.reconcile(&layout, AT).expect("reconcile");
        assert!(layout.partial_audio(&id).expect("partial").exists());
        assert_eq!(store.meeting(&id).expect("meeting").audio_state, AUDIO_MISSING);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_repaired_partial_plays_its_real_length() {
        let root = temp_root("partial-length");
        let layout = MeetingLayout::new(&root);
        layout.ensure().expect("layout");
        let mut store = Store::open_in_memory().expect("store");
        let id = model::new_id();
        recorded(&mut store, &id, AUDIO_RECORDING);
        crashed_partial(&layout, &id, 16_000);

        store.reconcile(&layout, AT).expect("reconcile");
        let probe = probe_wav(&layout.audio(&id).expect("audio")).expect("probe");
        // Exactly one second was captured. A header rewritten from the bytes on
        // disk must report that, not the zero it was sealed with.
        assert!(
            (probe.duration_ms - 1_000).abs() <= 2,
            "one second of frames probed as {}ms",
            probe.duration_ms
        );
        assert_eq!(probe.sample_rate, 16_000);
        assert_eq!(probe.channels, 2);
        assert_eq!(
            store.meeting(&id).expect("meeting").duration_ms,
            probe.duration_ms
        );
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn recovery_interrupts_jobs_and_keeps_the_published_transcript() {
        let root = temp_root("jobs");
        let layout = MeetingLayout::new(&root);
        layout.ensure().expect("layout");
        let mut store = Store::open_in_memory().expect("store");
        let id = model::new_id();
        recorded(&mut store, &id, AUDIO_READY);
        std::fs::create_dir_all(layout.item_dir(&id).expect("dir")).expect("mkdir");
        std::fs::write(layout.audio(&id).expect("audio"), wav(8_000)).expect("write");
        store.set_duration(&id, 500, AT).expect("duration");
        let published = store
            .publish_transcript(
                &id,
                "whisper-small",
                "zh",
                500,
                &[Segment {
                    segment_id: "s1".into(),
                    start_ms: 0,
                    end_ms: 400,
                    text: "上一版".into(),
                }],
                AT,
            )
            .expect("publish");

        let job = model::new_job_id();
        store
            .enqueue_job(&NewJob {
                job_id: &job,
                meeting_id: &id,
                model_id: "whisper-small",
                model_revision: "",
                language: "zh",
                at: AT,
            })
            .expect("enqueue");

        let report = store.reconcile(&layout, AT).expect("reconcile");
        assert_eq!(report.interrupted_jobs, 1);
        assert_eq!(store.job(&job).expect("job").status, JOB_INTERRUPTED);
        // The previous version is untouched and still active.
        let meeting = store.meeting(&id).expect("meeting");
        assert_eq!(meeting.active_transcript_version, published.version);
        assert_eq!(
            store.segment_count(&id, published.version).expect("count"),
            1
        );
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_failed_job_keeps_its_reason_code() {
        let mut store = Store::open_in_memory().expect("store");
        let id = model::new_id();
        recorded(&mut store, &id, AUDIO_READY);
        let job = model::new_job_id();
        store
            .enqueue_job(&NewJob {
                job_id: &job,
                meeting_id: &id,
                model_id: "whisper-small",
                model_revision: "",
                language: "auto",
                at: AT,
            })
            .expect("enqueue");
        store.claim_next_job(AT).expect("claim");
        store
            .update_job(&job, JOB_FAILED, -1, codes::MODEL_MISSING, 0, AT)
            .expect("update");
        let row = store.job(&job).expect("job");
        assert_eq!(row.status, JOB_FAILED);
        assert_eq!(row.error_code, codes::MODEL_MISSING);
        // A finished job frees the slot: the page can offer retry.
        assert!(store.active_job(&id).expect("active").is_none());
        store
            .update_job(&job, JOB_SUCCEEDED, 100, "", 1, AT)
            .expect("reuse row");
        store
            .update_job(&job, JOB_CANCELED, -1, "", 0, AT)
            .expect("cancel");
        assert_eq!(store.job(&job).expect("job").status, JOB_CANCELED);
    }

    #[test]
    fn updating_a_job_that_does_not_exist_is_an_error() {
        let mut store = Store::open_in_memory().expect("store");
        assert!(store
            .update_job("job-does-not-exist", JOB_SUCCEEDED, 100, "", 1, AT)
            .is_err());
    }

    #[test]
    fn a_setting_round_trips_and_is_absent_before_it_is_written() {
        let mut store = Store::open_in_memory().expect("store");
        assert!(store.setting("transcription.language").expect("read").is_none());

        store
            .set_setting("transcription.language", "zh")
            .expect("write");
        assert_eq!(
            store.setting("transcription.language").expect("read"),
            Some("zh".to_string())
        );

        // Writing again replaces instead of failing on the primary key.
        store
            .set_setting("transcription.language", "system")
            .expect("overwrite");
        assert_eq!(
            store.setting("transcription.language").expect("read"),
            Some("system".to_string())
        );
    }

    #[test]
    fn the_database_is_written_at_the_schema_this_build_reads() {
        let store = Store::open_in_memory().expect("store");
        let version: i64 = store
            .connection
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .expect("version");
        assert_eq!(version, SCHEMA_VERSION);
        assert_eq!(version, 2, "v2 added meeting_settings");
    }

    #[test]
    fn a_newer_schema_is_refused_instead_of_half_read() {
        let store = Store::open_in_memory().expect("store");
        store
            .connection
            .pragma_update(None, "user_version", SCHEMA_VERSION + 1)
            .expect("bump");
        let path = temp_root("schema").join("meetings.sqlite3");
        drop(store);
        // Reopen a real file to exercise the check; the in-memory handle cannot
        // be reopened once dropped, so build a file with a future version.
        let future = Connection::open(&path).expect("open");
        future
            .pragma_update(None, "user_version", SCHEMA_VERSION + 1)
            .expect("bump");
        drop(future);
        assert!(matches!(Store::open(&path), Err(Error::Storage(_))));
        std::fs::remove_dir_all(path.parent().expect("parent")).ok();
    }

    #[test]
    fn an_audio_state_change_is_visible_in_the_list() {
        let mut store = Store::open_in_memory().expect("store");
        let id = model::new_id();
        recorded(&mut store, &id, AUDIO_RECORDING);
        store
            .set_audio_state(&id, AUDIO_FAILED, codes::STORAGE_UNAVAILABLE, AT)
            .expect("state");
        let row = store.list(10, 0).expect("list").remove(0);
        assert_eq!(row.audio_state, AUDIO_FAILED);
        assert_eq!(row.last_error_code, codes::STORAGE_UNAVAILABLE);
    }

    #[test]
    fn a_cleanup_is_finished_only_after_the_files_are_gone() {
        let root = temp_root("sweep");
        let layout = MeetingLayout::new(&root);
        layout.ensure().expect("layout");
        let mut store = Store::open_in_memory().expect("store");
        let id = model::new_id();
        recorded(&mut store, &id, AUDIO_READY);
        std::fs::create_dir_all(layout.item_dir(&id).expect("dir")).expect("mkdir");
        std::fs::write(layout.audio(&id).expect("audio"), wav(8_000)).expect("write");
        store.mark_cleanup(&id, AT).expect("mark");

        assert_eq!(store.sweep_cleanup(&layout).expect("sweep"), 1);
        assert!(store.meeting(&id).is_err(), "the row is gone");
        assert!(!layout.item_dir(&id).expect("dir").exists());
        // Sweeping again is a no-op, which is what makes it safe to run on
        // every start-up.
        assert_eq!(store.sweep_cleanup(&layout).expect("sweep"), 0);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_missing_item_folder_still_finishes_the_cleanup() {
        let root = temp_root("sweep-missing");
        let layout = MeetingLayout::new(&root);
        layout.ensure().expect("layout");
        let mut store = Store::open_in_memory().expect("store");
        let id = model::new_id();
        recorded(&mut store, &id, AUDIO_READY);
        store.mark_cleanup(&id, AT).expect("mark");
        // The folder was already removed (by the user, by a cleaner): the row
        // must not stay behind forever because of it.
        assert_eq!(store.sweep_cleanup(&layout).expect("sweep"), 1);
        assert!(store.meeting(&id).is_err());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_chinese_path_with_spaces_round_trips() {
        let root = std::env::temp_dir().join(format!(
            "anvil 会议 记录-{}-{}",
            std::process::id(),
            model::new_id()
        ));
        std::fs::create_dir_all(&root).expect("temp root");
        let layout = MeetingLayout::new(&root);
        layout.ensure().expect("layout");
        let mut store = Store::open_in_memory().expect("store");
        let id = model::new_id();
        recorded(&mut store, &id, AUDIO_READY);
        std::fs::create_dir_all(layout.item_dir(&id).expect("dir")).expect("mkdir");
        std::fs::write(layout.audio(&id).expect("audio"), wav(8_000)).expect("write");
        assert_eq!(
            probe_wav(&layout.audio(&id).expect("audio"))
                .expect("probe")
                .duration_ms,
            500
        );
        assert_eq!(store.list(10, 0).expect("list").len(), 1);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn reopening_a_database_keeps_the_rows_and_the_schema_version() {
        let root = temp_root("reopen");
        let path = root.join("meetings.sqlite3");
        let id = model::new_id();
        {
            let mut store = Store::open(&path).expect("open");
            recorded(&mut store, &id, AUDIO_READY);
        }
        let mut store = Store::open(&path).expect("reopen");
        assert_eq!(store.meeting(&id).expect("meeting").id, id);
        let version: i64 = store
            .connection
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .expect("version");
        assert_eq!(version, SCHEMA_VERSION);
        // Migrating twice must not touch the data.
        store.migrate().expect("migrate again");
        assert_eq!(store.count().expect("count"), 1);
        std::fs::remove_dir_all(&root).ok();
    }
}
