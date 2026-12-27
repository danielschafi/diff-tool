//! Resolve display markers without rewriting saved review anchors.

use crate::wire::{Anchor, AnchorSide, DiffFile, DiffLine, DiffLineType, DiffResponse};

/// An inclusive range of source rows in the current diff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Marker {
    /// Index into the supplied file list.
    pub file: usize,
    /// Index into the file's hunks.
    pub hunk: usize,
    /// Index of the first row in the hunk.
    pub start_row: usize,
    /// Index of the last row in the hunk, where the note marker can appear.
    pub end_row: usize,
    /// Side on which both endpoints appear.
    pub side: AnchorSide,
}

/// Find a marker on the anchor's side, or return `None` for history only.
///
/// Saved text must match exactly and uniquely on the selected side. Legacy
/// anchors without text can only resolve at their saved line.
#[must_use]
pub fn resolve_marker(anchor: &Anchor, files: &[DiffFile]) -> Option<Marker> {
    resolve(anchor, files, false)
}

/// Resolve a marker with revision-aware preference for its saved position.
#[must_use]
pub fn resolve_in_diff(anchor: &Anchor, diff: &DiffResponse) -> Option<Marker> {
    resolve(
        anchor,
        &diff.files,
        anchor.revision.as_deref() == Some(diff.revision.as_str()),
    )
}

fn resolve(anchor: &Anchor, files: &[DiffFile], same_revision: bool) -> Option<Marker> {
    let side = anchor.side.unwrap_or(if anchor.new_line.is_some() {
        AnchorSide::New
    } else {
        AnchorSide::Old
    });
    let (start, end) = match side {
        AnchorSide::Old => (anchor.old_line?, anchor.end_old_line),
        AnchorSide::New => (anchor.new_line?, anchor.end_new_line),
    };
    let end = end.unwrap_or(start);
    let text: Vec<_> = anchor
        .original_text
        .as_deref()
        .into_iter()
        .flat_map(|text| text.split('\n'))
        .collect();

    let span = end.checked_sub(start);
    let text_matches_span = text
        .len()
        .checked_sub(1)
        .and_then(|len| u32::try_from(len).ok())
        .is_some_and(|len| Some(len) == span);

    // Prefer the displayed path over a rename's old path if both exist.
    let (file, entry) = files
        .iter()
        .enumerate()
        .find(|(_, file)| !file.new_path.is_empty() && file.new_path == anchor.path)
        .or_else(|| {
            files
                .iter()
                .enumerate()
                .find(|(_, file)| !file.old_path.is_empty() && file.old_path == anchor.path)
        })?;

    let mut found = None;
    let mut ambiguous = false;
    let mut rows = Vec::new();
    for (hunk, entry) in entry.hunks.iter().enumerate() {
        rows.clear();
        rows.extend(entry.lines.iter().enumerate().filter_map(|(row, line)| {
            source_number(line, side).map(|number| (row, number, line.text.as_str()))
        }));
        for (index, &(row, number, _)) in rows.iter().enumerate() {
            let matched_end = if anchor.original_text.is_none() {
                (number == start).then_some(row)
            } else if text_matches_span {
                match_end(&rows[index..], &text)
            } else {
                None
            };
            if let Some(end_row) = matched_end {
                let marker = Marker {
                    file,
                    hunk,
                    start_row: row,
                    end_row,
                    side,
                };
                if same_revision && number == start {
                    return Some(marker);
                }
                if found.is_some() {
                    ambiguous = true;
                } else {
                    found = Some(marker);
                }
            }
        }
    }
    if ambiguous { None } else { found }
}

fn source_number(line: &DiffLine, side: AnchorSide) -> Option<u32> {
    match (side, line.kind) {
        (AnchorSide::Old, DiffLineType::Context | DiffLineType::Delete) => line.old_line,
        (AnchorSide::New, DiffLineType::Context | DiffLineType::Add) => line.new_line,
        (_, DiffLineType::Meta)
        | (AnchorSide::Old, DiffLineType::Add)
        | (AnchorSide::New, DiffLineType::Delete) => None,
    }
}

fn match_end(rows: &[(usize, u32, &str)], text: &[&str]) -> Option<usize> {
    let candidate = rows.get(..text.len())?;
    if !candidate.iter().zip(text).all(|(row, text)| row.2 == *text)
        || !candidate
            .windows(2)
            .all(|pair| pair[0].1.checked_add(1) == Some(pair[1].1))
    {
        return None;
    }
    candidate.last().map(|row| row.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{DiffHunk, FileStatus};
    use AnchorSide::{New, Old};
    use DiffLineType::{Add, Context, Delete, Meta};

    fn anchor(side: AnchorSide, text: &str, start: u32, end: Option<u32>) -> Anchor {
        serde_json::from_value(serde_json::json!({
            "path": "before.rs",
            "oldLine": (side == Old).then_some(start),
            "newLine": (side == New).then_some(start),
            "endOldLine": end.filter(|_| side == Old),
            "endNewLine": end.filter(|_| side == New),
            "side": side,
            "revision": "saved-revision",
            "originalText": text,
            "futureField": {"nested": [null, "🦀", 2]}
        }))
        .unwrap()
    }

    fn line(kind: DiffLineType, text: &str, old: Option<u32>, new: Option<u32>) -> DiffLine {
        DiffLine {
            kind,
            text: text.into(),
            old_line: old,
            new_line: new,
        }
    }

    fn hunk(lines: Vec<DiffLine>) -> DiffHunk {
        DiffHunk {
            header: String::new(),
            old_start: 0,
            new_start: 0,
            lines,
        }
    }

    fn file(new_path: &str, status: FileStatus, hunks: Vec<DiffHunk>) -> DiffFile {
        DiffFile {
            id: "file".into(),
            submodule_path: None,
            old_path: "before.rs".into(),
            new_path: new_path.into(),
            status,
            additions: 0,
            deletions: 0,
            hunks,
        }
    }

    fn resolve(anchor: &Anchor, files: &[DiffFile]) -> Option<Marker> {
        let saved = serde_json::to_vec(anchor).unwrap();
        let marker = resolve_marker(anchor, files);
        assert_eq!(serde_json::to_vec(anchor).unwrap(), saved);
        marker
    }

    #[test]
    fn duplicate_text_is_ambiguous_even_at_saved_line() {
        let files = [file(
            "before.rs",
            FileStatus::Modified,
            vec![
                hunk(vec![line(Add, "same", None, Some(12))]),
                hunk(vec![line(Add, "same", None, Some(8))]),
            ],
        )];
        for start in [8, 10, 12] {
            assert_eq!(resolve(&anchor(New, "same", start, None), &files), None);
        }
    }

    #[test]
    fn current_revision_prefers_matching_saved_position() {
        let mut diff = DiffResponse {
            id: String::new(),
            revision: "saved-revision".into(),
            source: crate::wire::DiffSource::Worktree,
            label: String::new(),
            base: String::new(),
            target: String::new(),
            previews: Default::default(),
            files: vec![file(
                "before.rs",
                FileStatus::Modified,
                vec![
                    hunk(vec![line(Add, "same", None, Some(8))]),
                    hunk(vec![line(Add, "same", None, Some(12))]),
                ],
            )],
            summary: crate::wire::DiffSummary {
                files: 1,
                additions: 2,
                deletions: 0,
            },
        };
        let saved = anchor(New, "same", 12, None);
        assert_eq!(resolve_in_diff(&saved, &diff).unwrap().hunk, 1);
        diff.revision = "other".into();
        assert_eq!(resolve_in_diff(&saved, &diff), None);
        diff.revision = "saved-revision".into();
        diff.files[0].hunks[1].lines[0].text = "changed".into();
        assert_eq!(resolve_in_diff(&saved, &diff).unwrap().hunk, 0);
    }

    #[test]
    fn multiline_match_uses_full_same_side_text_and_returns_both_endpoints() {
        let files = [file(
            "before.rs",
            FileStatus::Modified,
            vec![hunk(vec![
                line(Add, "", None, Some(10)),
                line(Add, "wrong", None, Some(11)),
                line(Add, "", None, Some(12)),
                line(Delete, "opposite", Some(30), None),
                line(Meta, "no newline", None, None),
                line(Context, "\t🦀  ", Some(31), Some(13)),
            ])],
        )];
        assert_eq!(
            resolve(&anchor(New, "\n\t🦀  ", 10, Some(11)), &files),
            Some(Marker {
                file: 0,
                hunk: 0,
                start_row: 2,
                end_row: 5,
                side: New,
            })
        );
    }

    #[test]
    fn empty_text_matches_a_blank_line_but_missing_text_falls_back() {
        let files = [file(
            "before.rs",
            FileStatus::Modified,
            vec![hunk(vec![
                line(Add, "not blank", None, Some(5)),
                line(Add, "", None, Some(6)),
            ])],
        )];
        let mut saved = anchor(New, "", 5, None);
        assert_eq!(resolve(&saved, &files).unwrap().start_row, 1);
        saved.original_text = None;
        assert_eq!(resolve(&saved, &files).unwrap().start_row, 0);
    }

    #[test]
    fn range_does_not_cross_hunks_or_source_gaps() {
        let files = [file(
            "before.rs",
            FileStatus::Modified,
            vec![
                hunk(vec![line(Add, "first", None, Some(5))]),
                hunk(vec![line(Add, "second", None, Some(6))]),
                hunk(vec![
                    line(Add, "first", None, Some(7)),
                    line(Add, "second", None, Some(9)),
                ]),
            ],
        )];
        assert_eq!(
            resolve(&anchor(New, "first\nsecond", 7, Some(8)), &files),
            None
        );
    }

    #[test]
    fn rename_matches_both_paths_and_uses_only_the_current_file_index() {
        let mut unrelated = file("unrelated.rs", FileStatus::Added, vec![]);
        unrelated.old_path.clear();
        let files = [
            unrelated,
            file(
                "after.rs",
                FileStatus::Renamed,
                vec![hunk(vec![line(Context, "same", Some(1), Some(4))])],
            ),
        ];
        let mut saved = anchor(New, "same", 1, None);
        assert_eq!(resolve(&saved, &files).unwrap().file, 1);
        saved.path = "after.rs".into();
        assert_eq!(resolve(&saved, &files).unwrap().file, 1);
    }

    #[test]
    fn deleted_file_can_show_old_side_markers_but_not_new_side_markers() {
        let files = [file(
            "",
            FileStatus::Deleted,
            vec![hunk(vec![line(Delete, "gone", Some(4), None)])],
        )];
        assert_eq!(
            resolve(&anchor(Old, "gone", 4, None), &files).unwrap().side,
            Old
        );
        assert_eq!(resolve(&anchor(New, "gone", 4, None), &files), None);
    }

    #[test]
    fn fallback_ignores_opposite_side_and_metadata_even_when_text_matches() {
        let files = [file(
            "before.rs",
            FileStatus::Modified,
            vec![hunk(vec![
                line(Delete, "target", Some(8), None),
                line(Add, "changed", None, Some(8)),
                line(Meta, "target", None, Some(9)),
                line(Add, "later", None, Some(10)),
            ])],
        )];
        let mut saved = anchor(New, "target", 9, None);
        saved.old_line = Some(8);
        assert_eq!(resolve(&saved, &files), None);
        saved.side = None;
        assert_eq!(resolve(&saved, &files), None);
    }

    #[test]
    fn absent_file_keeps_the_anchor_for_history_without_a_marker() {
        let mut other = file(
            "other.rs",
            FileStatus::Modified,
            vec![hunk(vec![line(Add, "same", None, Some(4))])],
        );
        other.old_path = "other.rs".into();
        assert_eq!(resolve(&anchor(New, "same", 4, None), &[other]), None);
    }
    #[test]
    fn unrelated_line_changes_keep_other_notes_pinned() {
        let diff = |revision: &str, lines: Vec<DiffLine>| DiffResponse {
            id: String::new(),
            revision: revision.into(),
            source: crate::wire::DiffSource::Worktree,
            label: String::new(),
            base: String::new(),
            target: String::new(),
            previews: Default::default(),
            files: vec![file("before.rs", FileStatus::Modified, vec![hunk(lines)])],
            summary: crate::wire::DiffSummary {
                files: 1,
                additions: 3,
                deletions: 0,
            },
        };

        let keep = anchor(New, "keep", 1, None);
        let edit = anchor(New, "edit", 2, None);

        // A change elsewhere pushes the pinned line down a row: it still resolves by text.
        let shifted = diff(
            "current-revision",
            vec![
                line(Add, "inserted", None, Some(1)),
                line(Add, "keep", None, Some(2)),
            ],
        );
        let marker = resolve_in_diff(&keep, &shifted).unwrap();
        assert_eq!(marker.start_row, 1);
        assert_eq!(marker.end_row, 1);

        // Only a note whose own line changed becomes detached.
        let changed = diff(
            "current-revision",
            vec![
                line(Add, "keep", None, Some(1)),
                line(Add, "edit changed", None, Some(2)),
            ],
        );
        assert!(resolve_in_diff(&keep, &changed).is_some());
        assert_eq!(resolve_in_diff(&edit, &changed), None);
    }
}
