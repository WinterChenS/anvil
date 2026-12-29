//! One transcription job, on its own thread and its own database connection.
//!
//! The thread does not hold the service mutex: SQLite in WAL mode with a busy
//! timeout lets the page keep reading while the engine writes. That also keeps
//! the CPU-bound loop out of the UI's lock, which matters more on the 4-core
//! reference machine than anywhere else.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::Serialize;
use tauri::{AppHandle, Emitter};

use super::model::{
    self, codes, JOB_CANCELED, JOB_FAILED, JOB_INTERRUPTED, JOB_RUNNING, JOB_SUCCEEDED,
};
use super::store::Store;
use super::tinyasr_engine;
use super::tinyasr_model::{TinyAsrPackSpec, TinyAsrPlan, TinyAsrStore};
use super::transcription::{self, EngineStore};
use super::{Error, Result};

/// Event name the page listens to. One event per meaningful change, not per
/// token: the plan caps surface updates and asks the page to draw its own clock.
pub const EVENT: &str = "anvil://meeting-transcription";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JobEvent {
    pub job_id: String,
    pub meeting_id: String,
    pub status: String,
    /// `0..=100`, or `-1` while the engine cannot say.
    pub progress: i64,
    pub error_code: String,
    pub version: i64,
}

/// The frozen TinyASR selection for a job whose model is a language pack.
///
/// Frozen at queue time like the language column: changing the model or the
/// language setting later cannot change what this job runs.
pub struct TinyAsrJob {
    pub store: TinyAsrStore,
    pub spec: &'static TinyAsrPackSpec,
    pub plan: TinyAsrPlan,
}

/// Everything a job needs. Owned values only, so the thread takes no borrow of
/// the service.
pub struct JobContext {
    pub db: PathBuf,
    pub audio: PathBuf,
    pub models: EngineStore,
    pub job_id: String,
    pub meeting_id: String,
    pub language: String,
    pub cancel: Arc<AtomicBool>,
    pub app: Option<AppHandle>,
    /// Present when `models` is TinyASR; absent for Whisper jobs.
    pub tinyasr: Option<TinyAsrJob>,
}

fn emit(app: &Option<AppHandle>, job_id: &str, meeting_id: &str, status: &str, progress: i64, error_code: &str, version: i64) {
    let Some(app) = app else { return };
    // Transcription belongs to the meeting page in the main window. Sending it
    // app-wide would push one meeting's progress into every auxiliary webview.
    let _ = app.emit_to(
        "main",
        EVENT,
        JobEvent {
            job_id: job_id.to_string(),
            meeting_id: meeting_id.to_string(),
            status: status.to_string(),
            progress,
            error_code: error_code.to_string(),
            version,
        },
    );
}

/// Write the job's terminal row and tell the page. Returns whether the page can
/// read that state.
fn finish(
    store: &mut Store,
    ctx: &JobContext,
    status: &str,
    progress: i64,
    code: &str,
    version: i64,
) -> bool {
    let at = anvil_session::clock::now_rfc3339();
    // Retry only after a failure. A write that landed is final: writing again
    // could replace a `succeeded` row for an already published version with
    // `interrupted`, and the page would offer a retry for a version that exists.
    let mut failure = store
        .update_job(&ctx.job_id, status, progress, code, version, &at)
        .err();
    if failure.is_some() {
        // The page polls this very row, so the lock that just refused the write
        // is usually released a moment later.
        failure = store
            .update_job(&ctx.job_id, status, progress, code, version, &at)
            .err();
    }
    let Some(error) = failure else {
        emit(&ctx.app, &ctx.job_id, &ctx.meeting_id, status, progress, code, version);
        return true;
    };

    // Leaving the row in `running` makes the page poll forever, so fall back to
    // `interrupted` — the status the page already offers a retry for — and keep
    // the caller's code so the sentence still names what happened. Not `failed`:
    // the caller passes `succeeded` when the transcript is already published,
    // and a published version must not be reported as a failure.
    match store.update_job(&ctx.job_id, JOB_INTERRUPTED, progress, code, version, &at) {
        Ok(()) => {
            eprintln!(
                "anvil: meetings: job {} could not record {}: {error}; recorded {JOB_INTERRUPTED}",
                ctx.job_id, status
            );
            emit(
                &ctx.app,
                &ctx.job_id,
                &ctx.meeting_id,
                JOB_INTERRUPTED,
                progress,
                code,
                version,
            );
            true
        }
        Err(interrupted_error) => {
            eprintln!(
                "anvil: meetings: job {} could not record {}: {error}; nor {JOB_INTERRUPTED}: {interrupted_error}",
                ctx.job_id, status
            );
            false
        }
    }
}

/// Run to a terminal state. Never returns an error, and never leaves the row in
/// `running`: every failure — including a panic — is recorded on the job,
/// because the page reads the row rather than a dead thread.
pub fn run(ctx: JobContext) {
    let mut store = match Store::open(&ctx.db) {
        Ok(store) => store,
        Err(error) => {
            // The row was already claimed as `running`; returning without a word
            // would leave the page polling it forever.
            eprintln!(
                "anvil: meetings: job {} cannot open the database: {error}",
                ctx.job_id
            );
            return;
        }
    };

    let at = anvil_session::clock::now_rfc3339();
    let _ = store.update_job(&ctx.job_id, JOB_RUNNING, -1, "", 0, &at);
    emit(
        &ctx.app,
        &ctx.job_id,
        &ctx.meeting_id,
        JOB_RUNNING,
        -1,
        "",
        0,
    );

    // The engine is native code with an FFI boundary (whisper.cpp, the ONNX
    // runtime in the VAD). A panic there has no `Result` to write: unwinding
    // past this thread used to leave the row `running`, and the page polls that
    // row, so the transcript sat on "loading" until the app was restarted —
    // which is what a missing runtime library looked like on macOS. Everything
    // below publishes through `finish`, so a caught panic lands in the same
    // place a failed decode does.
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        execute(&mut store, &ctx);
    }));
    if outcome.is_err() {
        crate::log::error(format!(
            "meetings: the transcription of {} ended in a panic; recording {} so the page can offer a retry",
            ctx.meeting_id,
            JOB_FAILED
        ));
        finish(&mut store, &ctx, JOB_FAILED, -1, codes::INTERNAL, 0);
    }
}

/// The pass itself: verify the weights, run the engine, publish or report.
fn execute(store: &mut Store, ctx: &JobContext) {
    // Verify before loading: a truncated or replaced file must fail with a code
    // the page can translate, not with a decoder that reads past the end.
    if let Err(error) = ctx.models.verify() {
        finish(store, ctx, JOB_FAILED, -1, error.code(), 0);
        return;
    }

    let app = ctx.app.clone();
    let job_id = ctx.job_id.clone();
    let meeting_id = ctx.meeting_id.clone();
    let mut last_progress = i32::MIN;
    let report = move |progress: i32| {
        // Two percent steps keep the event stream quiet enough for the UI
        // thread while still looking alive on a long meeting. The first
        // report must not subtract from `i32::MIN`, which overflows in debug
        // builds and would turn a real job into an `INTERNAL` failure.
        if last_progress == i32::MIN || progress - last_progress >= 2 || progress == 100 {
            last_progress = progress;
            emit(
                &app,
                &job_id,
                &meeting_id,
                JOB_RUNNING,
                i64::from(progress),
                "",
                0,
            );
        }
    };
    let outcome = match &ctx.models {
        EngineStore::Whisper(_) => transcription::transcribe_with_model(
            &ctx.models.resolved().unwrap_or_else(|| ctx.models.path()),
            &ctx.audio,
            &ctx.language,
            Arc::clone(&ctx.cancel),
            report,
            // The final pass may use every core; see `inference_threads`.
            0,
        ),
        EngineStore::TinyAsr(_) => match &ctx.tinyasr {
            Some(job) => tinyasr_engine::transcribe_tinyasr(
                &job.store,
                job.spec,
                &job.plan,
                &ctx.audio,
                Arc::clone(&ctx.cancel),
                report,
            ),
            None => Err(Error::conflict(
                codes::MODEL_MISSING,
                "the TinyASR language plan was not frozen for this job",
            )),
        },
    };

    let (segments, audio_ms) = match outcome {
        Ok(result) => result,
        Err(error) => {
            let status = if error.code() == codes::CANCELED {
                JOB_CANCELED
            } else {
                JOB_FAILED
            };
            finish(store, ctx, status, -1, error.code(), 0);
            return;
        }
    };

    // A cancel that landed between the last segment and this point still means
    // the user asked for no transcript.
    if ctx.cancel.load(Ordering::Relaxed) {
        finish(store, ctx, JOB_CANCELED, -1, codes::CANCELED, 0);
        return;
    }

    use model::TranscriptHeader;
    let published: Result<TranscriptHeader> = store.publish_transcript(
        &ctx.meeting_id,
        ctx.models.id(),
        &ctx.language,
        audio_ms,
        &segments,
        &anvil_session::clock::now_rfc3339(),
    );
    match published {
        Ok(header) => {
            finish(store, ctx, JOB_SUCCEEDED, 100, "", header.version);
        }
        Err(error) => {
            crate::log::error(format!(
                "meetings: publishing the transcript of {} failed: {} ({})",
                ctx.meeting_id,
                error.code(),
                error
            ));
            finish(store, ctx, JOB_FAILED, -1, error.code(), 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `finish` is the only thing that tells the page a job is over, so a row it
    /// could not write must be reported. `false` is what stops `run` from
    /// treating a still-`running` row as recorded.
    #[test]
    fn finish_reports_a_terminal_row_it_could_not_write() {
        let mut store = Store::open_in_memory().expect("store");
        let ctx = JobContext {
            db: PathBuf::new(),
            audio: PathBuf::new(),
            models: EngineStore::Whisper(super::super::transcription::ModelStore::new(
                &std::env::temp_dir(),
            )),
            job_id: "job-does-not-exist".to_string(),
            meeting_id: "meeting-does-not-exist".to_string(),
            language: "zh".to_string(),
            cancel: Arc::new(AtomicBool::new(false)),
            app: None,
            tinyasr: None,
        };
        // Every attempt — the status twice, then `interrupted` — hits no row.
        assert!(!finish(&mut store, &ctx, JOB_SUCCEEDED, 100, "", 7));
    }
}
