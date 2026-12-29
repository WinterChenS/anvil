//! Real-model end-to-end check for the TinyASR meeting path.
//!
//! Ignored by default: it needs an installed data root and a 16 kHz mono WAV.
//! Run with:
//! `ANVIL_TINYASR_DATA_ROOT=<root with models/tinyasr installed> \
//!  ANVIL_TINYASR_WAV=<wav> ANVIL_TINYASR_LOCALE=zh-CN \
//!  cargo test --locked -p anvil --test tinyasr_meeting_e2e -- --ignored --nocapture`

use std::path::Path;
use std::time::{Duration, Instant};

use anvil::meetings::service::MeetingService;

#[test]
#[ignore = "needs a real TinyASR model root and 16 kHz mono WAV"]
fn a_real_meeting_imports_transcribes_and_publishes_with_tinyasr() {
    let source_root = std::env::var("ANVIL_TINYASR_DATA_ROOT").expect("ANVIL_TINYASR_DATA_ROOT");
    let wav = std::env::var("ANVIL_TINYASR_WAV").expect("ANVIL_TINYASR_WAV");
    let locale = std::env::var("ANVIL_TINYASR_LOCALE").unwrap_or_else(|_| "zh-CN".to_string());

    let data_root = std::env::temp_dir().join(format!(
        "anvil-tinyasr-e2e-{}-{}",
        std::process::id(),
        anvil::meetings::model::new_id()
    ));
    std::fs::create_dir_all(&data_root).expect("data root");
    copy_dir(
        &Path::new(&source_root).join("models"),
        &data_root.join("models"),
    );

    let service = MeetingService::new(data_root.clone());
    // The locale's pack is installed, so the catalog recommends it and both
    // passes resolve to TinyASR without touching Whisper.
    let catalog = service.model_catalog().expect("catalog");
    let preferred = anvil::meetings::transcription::preferred_model_id(&locale);
    assert!(
        catalog.models.iter().any(|model| model.id == preferred && model.installed && model.recommended),
        "the locale pack must be installed and recommended"
    );
    assert_eq!(catalog.final_model, preferred);

    let meeting = service.import(Path::new(&wav)).expect("import");
    // Import queues the first transcript automatically once the effective
    // model is installed. Exercise the manual call only when it did not.
    let mut detail = service.detail(&meeting.id).expect("detail");
    if detail.active_job.is_none() && detail.transcript_versions.is_empty() {
        let job = service
            .transcribe(&meeting.id, Some("zh"))
            .expect("queue transcription");
        assert_eq!(job.model_id, preferred);
        detail = service.detail(&meeting.id).expect("detail");
    }

    let deadline = Instant::now() + Duration::from_secs(120);
    while detail.active_job.is_some() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(200));
        detail = service.detail(&meeting.id).expect("detail");
    }
    assert!(detail.active_job.is_none(), "job should finish");
    assert!(
        detail.transcript_versions.iter().any(|version| version.version == 1),
        "a transcript version must be published: {detail:?}"
    );
    let transcript = service.transcript(&meeting.id, Some(1), 100, 0).expect("transcript");
    assert!(!transcript.segments.is_empty());
    println!("tinyasr e2e: {} segment(s)", transcript.segments.len());
    for segment in &transcript.segments {
        println!(
            "tinyasr e2e: {:>6}..{:>6} {}",
            segment.start_ms, segment.end_ms, segment.text
        );
    }
    assert!(
        transcript
            .segments
            .iter()
            .any(|segment| segment.text.chars().any(char::is_alphanumeric)),
        "the transcript must contain words"
    );
    std::fs::remove_dir_all(&data_root).ok();
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).expect("copy dir");
    for entry in std::fs::read_dir(from).expect("read dir") {
        let entry = entry.expect("entry");
        let target = to.join(entry.file_name());
        if entry.file_type().expect("file type").is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).expect("copy file");
        }
    }
}
