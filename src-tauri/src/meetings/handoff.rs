//! Handing a finished transcription to a conversation.
//!
//! The chat gets a file, not the database: [`crate::meetings::service::MeetingService::prepare_chat`]
//! renders one published version into `items/<id>/transcripts/v<n>.md` and returns
//! its path, so the page can attach it to the next message without ever naming a
//! path itself. The snapshot lives inside the meeting folder, which is what makes
//! deleting the meeting delete the attachment with it.
//!
//! The same module carries the meeting-notes Skill template. It is compiled in
//! with `include_str!` because the host ships no asset bundle for skills, and the
//! installer writes it only when the user has no copy of their own: an installed
//! skill is a file the user may have edited.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;

use super::layout::MeetingLayout;
use super::model::Segment;
use super::{Error, Result};

/// The opening message suggested to the conversation, in the user's language.
///
/// Fixed rather than composed from the meeting, so the same snapshot always reads
/// the same way no matter which page prepared it.
pub const CHAT_PROMPT: &str =
    "根据附件中的会议转写，按会议 Skill 整理纪要，列出决议、待办和待确认项，重要结论附时间戳。";

/// Directory name of the meeting Skill inside the runtime's skill root.
pub const SKILL_NAME: &str = "anvil-meeting-notes";

/// The Skill template, compiled into the binary.
pub const SKILL_TEMPLATE: &str = include_str!("skill/anvil-meeting-notes/SKILL.md");

/// Distinguishes the temporary files of two writes in the same process.
static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// What the page needs to hand one transcript to a conversation.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatHandoff {
    /// Absolute path of the snapshot, for the page to attach as a file.
    pub path: String,
    pub title: String,
    pub version: i64,
    pub language: String,
    pub duration_ms: i64,
    /// Segments rendered into the snapshot, so the page can show its size.
    pub segments: i64,
    pub prompt: String,
}

/// The result of installing the meeting Skill.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillInstall {
    /// Folder holding `SKILL.md`, existing one when `installed` is false.
    pub path: String,
    /// False when a copy was already there and was left untouched.
    pub installed: bool,
}

/// Render one transcript version as the Markdown handed to a chat.
///
/// One line per segment keeps the timestamps greppable for the model; a segment
/// whose text carries a line break is flattened, because a wrapped line would no
/// longer start with its own `[HH:MM:SS]`.
#[must_use]
pub fn render_markdown(
    title: &str,
    version: i64,
    model: &str,
    language: &str,
    duration_ms: i64,
    segments: &[Segment],
) -> String {
    let mut out = String::with_capacity(256 + segments.len() * 96);
    out.push_str("# ");
    out.push_str(title);
    out.push_str("\n\n- 时长：");
    out.push_str(&format_hms(duration_ms));
    out.push_str("\n- 转写版本：v");
    out.push_str(&version.to_string());
    out.push_str("（模型 ");
    out.push_str(model);
    out.push_str("，语言 ");
    out.push_str(language);
    out.push_str("）\n- 段数：");
    out.push_str(&segments.len().to_string());
    out.push_str("\n\n## 转写\n\n");
    for segment in segments {
        out.push('[');
        out.push_str(&format_hms(segment.start_ms));
        out.push_str("] ");
        out.push_str(&one_line(&segment.text));
        // `trim_end` drops the trailing space an empty segment would leave.
        let length = out.trim_end().len();
        out.truncate(length);
        out.push('\n');
    }
    out
}

/// `HH:MM:SS`, zero-padded and always with hours, so every stamp lines up in a
/// column and a two-hour meeting still reads unambiguously.
#[must_use]
pub fn format_hms(ms: i64) -> String {
    let total = ms.max(0) / 1000;
    format!(
        "{:02}:{:02}:{:02}",
        total / 3600,
        (total % 3600) / 60,
        total % 60
    )
}

/// Collapse runs of whitespace so one segment stays on one line.
fn one_line(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for word in text.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

/// Write the snapshot for one version and return its path.
///
/// The path is built from the meeting id and the version only, never from the
/// title, and the `transcripts` folder is re-checked against the meeting folder
/// after it exists: a junction dropped there later would otherwise send the
/// snapshot wherever it points.
///
/// The bytes land in a temporary file in the same folder and are renamed over the
/// target, so a reader sees either the previous snapshot or the complete new one.
pub fn write_snapshot(
    layout: &MeetingLayout,
    meeting_id: &str,
    version: i64,
    markdown: &str,
) -> Result<PathBuf> {
    let item = layout.ensure_item(meeting_id)?;
    let directory = layout.transcripts(meeting_id)?;
    std::fs::create_dir_all(&directory)?;
    assert_within(&item, &directory)?;

    let path = layout.snapshot(meeting_id, version)?;
    // Preparing a chat twice is normal; rewriting identical bytes would only
    // move the timestamp of a file the user may still be reading.
    if std::fs::read(&path).is_ok_and(|existing| existing == markdown.as_bytes()) {
        return Ok(path);
    }

    let temporary = directory.join(format!(
        ".v{version}.md.{}-{}.tmp",
        std::process::id(),
        TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    if let Err(error) = std::fs::write(&temporary, markdown.as_bytes()) {
        let _ = std::fs::remove_file(&temporary);
        return Err(Error::Io(error));
    }
    if let Err(error) = std::fs::rename(&temporary, &path) {
        let _ = std::fs::remove_file(&temporary);
        return Err(Error::Io(error));
    }
    Ok(path)
}

/// Refuse a folder that resolves outside its meeting folder.
fn assert_within(item: &Path, directory: &Path) -> Result<()> {
    let item = std::fs::canonicalize(item)
        .map_err(|error| Error::Storage(format!("the meeting folder cannot be resolved: {error}")))?;
    let directory = std::fs::canonicalize(directory).map_err(|error| {
        Error::Storage(format!("the transcript folder cannot be resolved: {error}"))
    })?;
    if !directory.starts_with(&item) {
        return Err(Error::Storage(format!(
            "{} is outside the meeting folder {}",
            directory.display(),
            item.display()
        )));
    }
    Ok(())
}

/// Install the meeting Skill under `root`, or report the copy already there.
///
/// An existing `SKILL.md` is the user's own: it may carry their wording and their
/// extra rules, so it is never overwritten.
pub fn install_skill(root: &Path) -> Result<SkillInstall> {
    let directory = root.join(SKILL_NAME);
    let manifest = directory.join("SKILL.md");
    if manifest.is_file() {
        return Ok(SkillInstall {
            path: crate::workspace::display_path(&directory),
            installed: false,
        });
    }
    std::fs::create_dir_all(&directory)?;
    std::fs::write(&manifest, SKILL_TEMPLATE.as_bytes())?;
    Ok(SkillInstall {
        path: crate::workspace::display_path(&directory),
        installed: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meetings::model::{self, AUDIO_READY, MODE_DUAL, NewMeeting, SOURCE_RECORDED};
    use crate::meetings::service::MeetingService;
    use crate::meetings::store::Store;

    fn temp_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "anvil-handoff-{tag}-{}-{}",
            std::process::id(),
            model::new_id()
        ));
        std::fs::create_dir_all(&root).expect("temp root");
        root
    }

    fn segment(id: &str, start_ms: i64, text: &str) -> Segment {
        Segment {
            segment_id: id.to_string(),
            start_ms,
            end_ms: start_ms + 2_000,
            text: text.to_string(),
        }
    }

    /// A meeting with one published transcript — the shape every read below needs.
    /// `duration_ms` has to cover the last segment: the store refuses a segment
    /// that runs past the audio.
    fn published(
        tag: &str,
        title: &str,
        duration_ms: i64,
        segments: &[Segment],
    ) -> (PathBuf, MeetingService, String) {
        let root = temp_root(tag);
        let id = model::new_id();
        let layout = MeetingLayout::new(&root);
        {
            let mut store = Store::open(&layout.database()).expect("store");
            store
                .create(&NewMeeting {
                    id: &id,
                    title,
                    source: SOURCE_RECORDED,
                    duration_ms,
                    audio_state: AUDIO_READY,
                    recording_mode: MODE_DUAL,
                    input_device: "",
                    output_device: "",
                    at: "2026-12-12T09:00:00Z",
                })
                .expect("create");
            std::fs::create_dir_all(layout.item_dir(&id).expect("dir")).expect("mkdir");
            store
                .publish_transcript(
                    &id,
                    "whisper-small",
                    "zh",
                    duration_ms,
                    segments,
                    "2026-12-12T10:00:00Z",
                )
                .expect("publish");
        }
        let service = MeetingService::new(root.clone());
        (root, service, id)
    }

    fn no_transcript(tag: &str, title: &str) -> (PathBuf, MeetingService, String) {
        let root = temp_root(tag);
        let id = model::new_id();
        let layout = MeetingLayout::new(&root);
        {
            let mut store = Store::open(&layout.database()).expect("store");
            store
                .create(&NewMeeting {
                    id: &id,
                    title,
                    source: SOURCE_RECORDED,
                    duration_ms: 30_000,
                    audio_state: AUDIO_READY,
                    recording_mode: MODE_DUAL,
                    input_device: "",
                    output_device: "",
                    at: "2026-12-12T09:00:00Z",
                })
                .expect("create");
            std::fs::create_dir_all(layout.item_dir(&id).expect("dir")).expect("mkdir");
        }
        let service = MeetingService::new(root.clone());
        (root, service, id)
    }

    #[test]
    fn the_snapshot_has_a_header_and_one_line_per_segment() {
        let segments = [
            segment("seg-1", 12_000, "先对齐进度"),
            segment("seg-2", 3_723_000, "发布定在周五"),
            segment("seg-3", 3_723_500, "换行也要在一行\n里"),
        ];
        let (root, service, id) = published("header", "周会", 3_800_000, &segments);

        let handoff = service.prepare_chat(&id, None).expect("prepare");
        assert_eq!(handoff.title, "周会");
        assert_eq!(handoff.version, 1);
        assert_eq!(handoff.language, "zh");
        assert_eq!(handoff.duration_ms, 3_800_000);
        assert_eq!(handoff.segments, 3);
        assert_eq!(handoff.prompt, CHAT_PROMPT);

        let text = std::fs::read_to_string(&handoff.path).expect("snapshot");
        assert!(text.starts_with("# 周会\n\n"), "{text:?}");
        assert!(text.contains("- 时长：01:03:20\n"), "{text:?}");
        assert!(
            text.contains("- 转写版本：v1（模型 whisper-small，语言 zh）\n"),
            "{text:?}"
        );
        assert!(text.contains("- 段数：3\n"), "{text:?}");
        assert!(text.contains("## 转写\n"), "{text:?}");
        assert!(text.contains("[00:00:12] 先对齐进度\n"), "{text:?}");
        assert!(text.contains("[01:02:03] 发布定在周五\n"), "{text:?}");
        assert!(text.contains("[01:02:03] 换行也要在一行 里\n"), "{text:?}");
        assert!(text.ends_with('\n'));
        assert!(!text.contains('\r'), "the snapshot is LF only: {text:?}");
        // Header lines (8), then exactly one line per segment.
        assert_eq!(text.lines().count(), 8 + segments.len());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn preparing_twice_returns_the_same_file() {
        let segments = [segment("seg-1", 1_000, "一件事")];
        let (root, service, id) = published("twice", "周会", 30_000, &segments);

        let first = service.prepare_chat(&id, None).expect("prepare");
        let stamp = std::fs::metadata(&first.path)
            .expect("metadata")
            .modified()
            .expect("mtime");
        let before = std::fs::read_to_string(&first.path).expect("read");

        let second = service.prepare_chat(&id, None).expect("prepare");
        assert_eq!(second.path, first.path);
        assert_eq!(
            std::fs::read_to_string(&second.path).expect("read"),
            before,
            "an unchanged snapshot must not be rewritten"
        );
        assert_eq!(
            std::fs::metadata(&second.path)
                .expect("metadata")
                .modified()
                .expect("mtime"),
            stamp,
            "the file must not even be touched"
        );
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn an_unknown_version_is_not_found() {
        let segments = [segment("seg-1", 1_000, "一件事")];
        let (root, service, id) = published("unknown", "周会", 30_000, &segments);

        let error = service
            .prepare_chat(&id, Some(99))
            .expect_err("version 99 was never published");
        assert!(matches!(error, Error::NotFound(_)), "{error:?}");
        assert_eq!(error.code(), model::codes::MEETING_NOT_FOUND);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_meeting_without_a_transcript_is_not_found() {
        let (root, service, id) = no_transcript("empty", "周会");

        let error = service.prepare_chat(&id, None).expect_err("no transcript");
        assert!(matches!(error, Error::NotFound(_)), "{error:?}");
        assert_eq!(error.code(), model::codes::MEETING_NOT_FOUND);
        // Nothing may be written for a meeting that has nothing to hand over.
        assert!(
            !MeetingLayout::new(&root)
                .transcripts(&id)
                .expect("dir")
                .exists()
        );
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn the_snapshot_stays_inside_the_meeting_folder() {
        let segments = [segment("seg-1", 1_000, "一件事")];
        let (root, service, id) = published("escape", "../../escape/../周会", 30_000, &segments);

        let handoff = service.prepare_chat(&id, None).expect("prepare");
        let item = MeetingLayout::new(&root).item_dir(&id).expect("item");
        let path = Path::new(&handoff.path);
        assert!(path.starts_with(&item), "{path:?} escapes {item:?}");
        assert_eq!(path.file_name().and_then(|name| name.to_str()), Some("v1.md"));
        // A title that looks like a relative path must not create anything.
        assert!(!root.join("escape").exists());
        assert!(!item.parent().expect("items").join("escape").exists());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn installing_the_skill_creates_it_once() {
        let root = temp_root("skill");
        let manifest = root.join(SKILL_NAME).join("SKILL.md");

        let first = install_skill(&root).expect("install");
        assert!(first.installed);
        assert!(manifest.is_file());
        assert_eq!(
            std::fs::read_to_string(&manifest).expect("read"),
            SKILL_TEMPLATE
        );

        let second = install_skill(&root).expect("install");
        assert!(!second.installed);
        assert_eq!(second.path, first.path);

        // The user's own edits are the reason this never overwrites.
        std::fs::write(&manifest, "# 我自己改的\n").expect("write");
        let third = install_skill(&root).expect("install");
        assert!(!third.installed);
        assert_eq!(
            std::fs::read_to_string(&manifest).expect("read"),
            "# 我自己改的\n"
        );
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn the_skill_template_is_the_meeting_one() {
        // The template is compiled with `include_str!`, so its newlines are
        // whatever the checkout has. A Windows checkout with autocrlf hands
        // this test CRLF and used to fail on the front-matter opener alone.
        let template = SKILL_TEMPLATE.replace("\r\n", "\n");
        assert!(template.starts_with("---\n"), "{template}");
        assert!(template.contains("name: anvil-meeting-notes"));
        assert!(template.contains("待确认"));
        assert!(template.contains("[HH:MM:SS]"));
    }
}
