//! Real-model check for the TinyASR rolling preview over a growing WAV.
//!
//! Ignored by default: needs an installed TinyASR data root and a 16 kHz mono WAV.
//! Run with `ANVIL_TINYASR_DATA_ROOT=... ANVIL_TINYASR_WAV=... ANVIL_TINYASR_LOCALE=zh-CN
//! cargo test --locked -p anvil --test tinyasr_live_e2e -- --ignored --nocapture`.

use std::time::{Duration, Instant};

use anvil::meetings::layout::MeetingLayout;
use anvil::meetings::live::{LiveSpec, Pass};
use anvil::meetings::tinyasr_model::{pack_for_locale, plan_for_setting, TinyAsrStore};
use anvil::meetings::transcription::read_audio;

#[test]
#[ignore = "needs a real TinyASR model root and 16 kHz mono WAV"]
fn a_real_tinyasr_live_pass_commits_lines_and_partial() {
    let root = std::env::var("ANVIL_TINYASR_DATA_ROOT").expect("ANVIL_TINYASR_DATA_ROOT");
    let wav = std::env::var("ANVIL_TINYASR_WAV").expect("ANVIL_TINYASR_WAV");
    let locale = std::env::var("ANVIL_TINYASR_LOCALE").unwrap_or_else(|_| "zh-CN".to_string());
    let spec = pack_for_locale(&locale);
    let store = TinyAsrStore::new(std::path::Path::new(&root), spec);
    store.verify().expect("pack verifies");
    let samples = read_audio(std::path::Path::new(&wav)).expect("source wav");

    let meeting_root = std::env::temp_dir().join(format!(
        "anvil-tinyasr-live-{}-{}",
        std::process::id(),
        anvil::meetings::model::new_id()
    ));
    std::fs::create_dir_all(&meeting_root).expect("meeting root");
    let layout = MeetingLayout::new(&meeting_root);
    let id = anvil::meetings::model::new_id();
    layout.ensure_item(&id).expect("item");
    let path = layout.partial_audio(&id).expect("partial path");
    write_stereo_wav(&path, &samples);

    let plan = plan_for_setting("system", &locale);
    let pass = Pass::start(
        layout.clone(),
        &id,
        LiveSpec::TinyAsr {
            store,
            spec,
            plan,
        },
    );
    let live = pass.live();
    let deadline = Instant::now() + Duration::from_secs(120);
    while Instant::now() < deadline {
        let view = live.snapshot();
        if !view.lines.is_empty() && view.partial.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    pass.finish();
    let view = live.snapshot();
    println!("tinyasr live: {} line(s), partial={:?}, covered={}", view.lines.len(), view.partial, view.covered_ms);
    for line in &view.lines {
        println!("tinyasr live: {:>6} {}", line.at_ms, line.text);
    }
    let joined: String = view.lines.iter().map(|line| line.text.as_str()).collect::<Vec<_>>().join("");
    assert!(!joined.trim().is_empty(), "the live pass must produce committed text: {view:?}");
    assert!(view.partial.is_empty(), "finish clears the partial: {view:?}");
    assert!(view.error.is_none(), "no error: {view:?}");
    assert!(view.lines.iter().any(|line| line.at_ms >= 0));
    std::fs::remove_dir_all(&meeting_root).ok();
}

fn write_stereo_wav(path: &std::path::Path, samples: &[f32]) {
    let pcm: Vec<i16> = samples
        .iter()
        .flat_map(|sample| {
            let value = (sample.clamp(-1.0, 1.0) * 32767.0) as i16;
            [value, value]
        })
        .collect();
    let data_len = (pcm.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + pcm.len() * 2);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16_000u32.to_le_bytes());
    out.extend_from_slice(&(16_000 * 4u32).to_le_bytes());
    out.extend_from_slice(&4u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for value in pcm {
        out.extend_from_slice(&value.to_le_bytes());
    }
    std::fs::write(path, out).expect("write wav");
}
