//! Deletions recorded while a meeting is still running.
//!
//! The live transcript is a preview: the real one is written after the audio is
//! sealed. So a line deleted during the meeting cannot be deleted from a
//! transcript that does not exist yet — the intent is recorded instead, as a
//! range of the meeting, and applied the moment the final transcript lands:
//! the audio is muted and the words are dropped in the same pass.
//!
//! The list lives in the meeting's own folder, so deleting the meeting takes it
//! with it and nothing has to stay in step with a database row.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::layout::MeetingLayout;
use super::{Error, Result};

/// File name inside the meeting folder.
pub const FILE: &str = "deletions.json";

/// A stretch of the meeting the reader wants gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Range {
    pub start_ms: i64,
    pub end_ms: i64,
}

fn path_of(layout: &MeetingLayout, meeting_id: &str) -> Result<PathBuf> {
    Ok(layout.item_dir(meeting_id)?.join(FILE))
}

/// Everything marked so far. A missing file means nothing was marked.
pub fn list(layout: &MeetingLayout, meeting_id: &str) -> Result<Vec<Range>> {
    let path = path_of(layout, meeting_id)?;
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(Error::Storage(format!("deletions: {error}"))),
    };
    Ok(serde_json::from_str::<Vec<Range>>(&text).unwrap_or_default())
}

/// Add a range, merging anything it touches.
///
/// Merging matters at apply time: two adjacent deletions would otherwise trim a
/// segment twice and leave a hole in the text where the boundary was.
pub fn mark(layout: &MeetingLayout, meeting_id: &str, start_ms: i64, end_ms: i64) -> Result<Vec<Range>> {
    if end_ms <= start_ms || start_ms < 0 {
        return list(layout, meeting_id);
    }
    let mut ranges = list(layout, meeting_id)?;
    ranges.push(Range { start_ms, end_ms });
    ranges.sort_by_key(|range| range.start_ms);

    let mut merged: Vec<Range> = Vec::with_capacity(ranges.len());
    for range in ranges {
        match merged.last_mut() {
            Some(last) if range.start_ms <= last.end_ms => {
                last.end_ms = last.end_ms.max(range.end_ms);
            }
            _ => merged.push(range),
        }
    }

    let path = path_of(layout, meeting_id)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| Error::Storage(error.to_string()))?;
    }
    let text = serde_json::to_string_pretty(&merged)
        .map_err(|error| Error::Storage(error.to_string()))?;
    std::fs::write(&path, text).map_err(|error| Error::Storage(error.to_string()))?;
    Ok(merged)
}

/// Forget the list: applied, or the recording was discarded.
pub fn clear(layout: &MeetingLayout, meeting_id: &str) -> Result<()> {
    let path = path_of(layout, meeting_id)?;
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(Error::Storage(format!("deletions: {error}"))),
    }
}

/// Trim a segment's text by how much of its span a deletion covers.
///
/// Character positions are proportional: there is no word alignment between the
/// audio and the text, so the estimate assumes words are evenly spread across
/// the line. `None` means the whole segment goes.
pub fn trim_text(segment: &super::model::Segment, ranges: &[Range]) -> Option<String> {
    if ranges.is_empty() {
        return Some(segment.text.clone());
    }
    let length = (segment.end_ms - segment.start_ms).max(1) as f64;
    let chars: Vec<char> = segment.text.chars().collect();
    // Collected as intervals of the segment, in characters, then removed from
    // the end backwards so earlier offsets stay valid.
    let mut cuts: Vec<(usize, usize)> = Vec::new();
    for range in ranges {
        let overlap_start = range.start_ms.max(segment.start_ms);
        let overlap_end = range.end_ms.min(segment.end_ms);
        if overlap_end <= overlap_start {
            continue;
        }
        let from = ((overlap_start - segment.start_ms) as f64 / length * chars.len() as f64).floor() as usize;
        let to = ((overlap_end - segment.start_ms) as f64 / length * chars.len() as f64).ceil() as usize;
        cuts.push((from.min(chars.len()), to.min(chars.len())));
    }
    if cuts.is_empty() {
        return Some(segment.text.clone());
    }
    cuts.sort_by_key(|(from, _)| *from);
    let covered: usize = cuts.iter().map(|(from, to)| to.saturating_sub(*from)).sum();
    if covered >= chars.len() {
        return None;
    }
    let mut kept = chars;
    for (from, to) in cuts.into_iter().rev() {
        if from < to && to <= kept.len() {
            kept.drain(from..to);
        }
    }
    let text = kept.iter().collect::<String>().trim().to_string();
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

/// The file a caller can read to check what was recorded.
#[must_use]
pub fn file_for(layout: &MeetingLayout, meeting_id: &str) -> Option<PathBuf> {
    path_of(layout, meeting_id).ok().filter(|path| Path::new(path).exists())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meetings::model::Segment;

    fn segment(start: i64, end: i64, text: &str) -> Segment {
        Segment {
            segment_id: "seg-1".to_string(),
            start_ms: start,
            end_ms: end,
            text: text.to_string(),
        }
    }

    #[test]
    fn overlapping_marks_merge_so_a_boundary_is_not_trimmed_twice() {
        let root = std::env::temp_dir().join(format!("anvil-del-{}", std::process::id()));
        std::fs::create_dir_all(&root).expect("root");
        let layout = MeetingLayout::new(&root);
        layout.ensure().expect("layout");
        let id = crate::meetings::model::new_id();
        layout.ensure_item(&id).expect("item");

        mark(&layout, &id, 1_000, 2_000).expect("first");
        mark(&layout, &id, 1_800, 3_000).expect("second");
        mark(&layout, &id, 5_000, 6_000).expect("third");

        let ranges = list(&layout, &id).expect("list");
        assert_eq!(
            ranges,
            vec![
                Range {
                    start_ms: 1_000,
                    end_ms: 3_000
                },
                Range {
                    start_ms: 5_000,
                    end_ms: 6_000
                }
            ]
        );
        clear(&layout, &id).expect("clear");
        assert!(list(&layout, &id).expect("list").is_empty());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_fully_covered_line_is_dropped_and_a_partial_one_is_trimmed() {
        let line = segment(10_000, 20_000, "第一是会议记录的准确性，第二是转写的延迟。");
        // The whole span: the line goes.
        assert!(trim_text(&line, &[Range { start_ms: 9_000, end_ms: 21_000 }]).is_none());
        // The first half: about half the characters go.
        let trimmed = trim_text(&line, &[Range { start_ms: 10_000, end_ms: 15_000 }]).expect("text");
        assert!(trimmed.chars().count() < line.text.chars().count());
        assert!(trimmed.chars().count() > 5);
        // Nothing marked: the line is untouched.
        assert_eq!(trim_text(&line, &[]).expect("text"), line.text);
        // A range outside the line does not touch it either.
        assert_eq!(
            trim_text(&line, &[Range { start_ms: 0, end_ms: 1_000 }]).expect("text"),
            line.text
        );
    }
}
