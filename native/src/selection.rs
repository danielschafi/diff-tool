//! Resolve selections against source lines, never painted or truncated text.
use crate::wire::{Anchor, AnchorSide, DiffLine, DiffLineType, DiffResponse};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Position {
    pub file: usize,
    pub hunk: usize,
    pub line: usize,
    pub side: AnchorSide,
}

/// A contiguous same-side range with its original click as the anchor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Selection {
    anchor: Position,
    focus: Position,
}

impl Selection {
    pub fn single(position: Position) -> Self {
        Self {
            anchor: position,
            focus: position,
        }
    }

    /// Extend the focused end while keeping the original anchor.
    pub fn extend(self, end: Position) -> Option<Self> {
        if self.anchor.file != end.file
            || self.anchor.hunk != end.hunk
            || self.anchor.side != end.side
        {
            return None;
        }
        Some(Self {
            anchor: self.anchor,
            focus: end,
        })
    }

    pub fn anchor(&self) -> Position {
        self.anchor
    }

    pub fn focus(&self) -> Position {
        self.focus
    }

    /// Whether a source-side line index falls inside the selected range.
    pub fn contains(&self, position: Position) -> bool {
        if position.file != self.anchor.file
            || position.hunk != self.anchor.hunk
            || position.side != self.anchor.side
        {
            return false;
        }
        let start = self.anchor.line.min(self.focus.line);
        let end = self.anchor.line.max(self.focus.line);
        (start..=end).contains(&position.line)
    }

    pub fn anchor_to(self, diff: &DiffResponse) -> Option<Anchor> {
        self.anchor.anchor_to(self.focus, diff)
    }
}

/// Where a keyboard cursor rests on a source line: the new side when the
/// line has a new number (as a click on the line does), else the old side.
/// Metadata lines have no cursor position.
pub fn line_position(
    diff: &DiffResponse,
    file: usize,
    hunk: usize,
    line: usize,
) -> Option<Position> {
    Position::for_line(diff, file, hunk, line, AnchorSide::New)
        .or_else(|| Position::for_line(diff, file, hunk, line, AnchorSide::Old))
}

/// Move a keyboard cursor `delta` selectable lines through the reading order
/// of the whole diff: file by file, hunk by hunk, line by line. The cursor
/// lands on [`line_position`], so a context line is one step even though both
/// sides can anchor it.
pub fn step_line(diff: &DiffResponse, from: Position, delta: isize) -> Option<Position> {
    diff.files
        .get(from.file)?
        .hunks
        .get(from.hunk)?
        .lines
        .get(from.line)?;
    let forward = delta > 0;
    let mut file = from.file;
    let mut hunk = from.hunk;
    let mut line = from.line;
    for _ in 0..delta.unsigned_abs() {
        let mut next = neighbor_line(diff, file, hunk, line, forward)?;
        while line_position(diff, next.0, next.1, next.2).is_none() {
            next = neighbor_line(diff, next.0, next.1, next.2, forward)?;
        }
        (file, hunk, line) = next;
    }
    line_position(diff, file, hunk, line)
}

/// The line right after (or before) one line, crossing hunk and file edges.
fn neighbor_line(
    diff: &DiffResponse,
    file: usize,
    hunk: usize,
    line: usize,
    forward: bool,
) -> Option<(usize, usize, usize)> {
    if forward {
        let lines = diff.files.get(file)?.hunks.get(hunk)?.lines.len();
        if line + 1 < lines {
            return Some((file, hunk, line + 1));
        }
        if hunk + 1 < diff.files[file].hunks.len() {
            return Some((file, hunk + 1, 0));
        }
        if file + 1 < diff.files.len() {
            return Some((file + 1, 0, 0));
        }
        None
    } else {
        if line > 0 {
            return Some((file, hunk, line - 1));
        }
        if hunk > 0 {
            let previous = diff.files[file].hunks[hunk - 1].lines.len() - 1;
            return Some((file, hunk - 1, previous));
        }
        if file > 0 {
            let hunks = diff.files[file - 1].hunks.len() - 1;
            let previous = diff.files[file - 1].hunks[hunks].lines.len() - 1;
            return Some((file - 1, hunks, previous));
        }
        None
    }
}

/// Move toward the next line that carries `from`'s side, never leaving the
/// hunk, so a same-side range extension keeps one valid anchor. Additions
/// have no old side and deletions have no new side; they are skipped.
pub fn step_line_side(diff: &DiffResponse, from: Position, delta: isize) -> Option<Position> {
    let lines = &diff.files.get(from.file)?.hunks.get(from.hunk)?.lines;
    let mut line = from.line as isize;
    loop {
        line += delta;
        if line < 0 || line as usize >= lines.len() {
            return None;
        }
        if let Some(position) =
            Position::for_line(diff, from.file, from.hunk, line as usize, from.side)
        {
            return Some(position);
        }
    }
}

/// The first selectable line of a hunk, for keyboard hunk jumps.
pub fn first_line_of_hunk(diff: &DiffResponse, file: usize, hunk: usize) -> Option<Position> {
    let lines = &diff.files.get(file)?.hunks.get(hunk)?.lines;
    (0..lines.len()).find_map(|line| line_position(diff, file, hunk, line))
}

/// The first selectable line of a file, for keyboard file jumps.
pub fn first_line_of_file(diff: &DiffResponse, file: usize) -> Option<Position> {
    let hunks = &diff.files.get(file)?.hunks;
    (0..hunks.len()).find_map(|hunk| first_line_of_hunk(diff, file, hunk))
}

fn number(line: &DiffLine, side: AnchorSide) -> Option<u32> {
    match (side, line.kind) {
        (_, DiffLineType::Meta)
        | (AnchorSide::Old, DiffLineType::Add)
        | (AnchorSide::New, DiffLineType::Delete) => None,
        (AnchorSide::Old, _) => line.old_line,
        (AnchorSide::New, _) => line.new_line,
    }
}

impl Position {
    /// A clickable source line; metadata and missing sides are not selectable.
    pub fn for_line(
        diff: &DiffResponse,
        file: usize,
        hunk: usize,
        line: usize,
        side: AnchorSide,
    ) -> Option<Self> {
        let entry = diff.files.get(file)?.hunks.get(hunk)?.lines.get(line)?;
        number(entry, side)?;
        Some(Self {
            file,
            hunk,
            line,
            side,
        })
    }

    /// Both endpoints must belong to the same loaded diff and hunk.
    pub fn anchor_to(self, end: Self, diff: &DiffResponse) -> Option<Anchor> {
        if self.file != end.file || self.hunk != end.hunk || self.side != end.side {
            return None;
        }
        let file = diff.files.get(self.file)?;
        let hunk = file.hunks.get(self.hunk)?;
        let lines = hunk
            .lines
            .get(self.line.min(end.line)..=self.line.max(end.line))?;
        let start = number(lines.first()?, self.side)?;
        let finish = number(lines.last()?, self.side)?;
        let mut text = String::new();
        let mut previous: Option<u32> = None;
        for line in lines {
            let Some(n) = number(line, self.side) else {
                continue;
            };
            if let Some(prev) = previous {
                if prev.checked_add(1) != Some(n) {
                    return None;
                }
                text.push('\n');
            }
            text.push_str(&line.text);
            previous = Some(n);
        }
        let old = self.side == AnchorSide::Old;
        let range = start != finish;
        Some(Anchor {
            path: if file.new_path.is_empty() {
                &file.old_path
            } else {
                &file.new_path
            }
            .clone(),
            old_line: old.then_some(start),
            new_line: (!old).then_some(start),
            end_old_line: (range && old).then_some(finish),
            end_new_line: (range && !old).then_some(finish),
            side: Some(self.side),
            revision: Some(diff.revision.clone()),
            original_text: Some(text),
            extra: Default::default(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use AnchorSide::{New, Old};

    fn fixture() -> DiffResponse {
        let raw = include_str!("../../scripts/gpui/contracts/worktree-diff.json");
        let json: serde_json::Value = serde_json::from_str(raw).unwrap();
        let mut diff: DiffResponse =
            serde_json::from_value(json["steps"][0]["response"]["body"].clone()).unwrap();
        use DiffLineType::*;
        diff.files[0].hunks[0].lines = [
            (Context, "", Some(5), Some(8)),
            (Delete, "\tcafé  ", Some(6), None),
            (Meta, "no newline", None, None),
            (Add, "🦀 e\u{301}", None, Some(9)),
            (Context, "end", Some(7), Some(10)),
        ]
        .into_iter()
        .map(|(kind, text, old_line, new_line)| DiffLine {
            kind,
            text: text.into(),
            old_line,
            new_line,
        })
        .collect();
        diff
    }

    fn pos(line: usize, side: AnchorSide) -> Position {
        Position {
            file: 0,
            hunk: 0,
            line,
            side,
        }
    }

    #[test]
    fn reverse_selection_keeps_side_and_exact_source_bytes() {
        let diff = fixture();
        let old = pos(4, Old).anchor_to(pos(0, Old), &diff).unwrap();
        assert_eq!(
            (old.old_line, old.end_old_line, old.new_line),
            (Some(5), Some(7), None)
        );
        assert_eq!(old.original_text.as_deref(), Some("\n\tcafé  \nend"));
        let new = pos(0, New).anchor_to(pos(4, New), &diff).unwrap();
        assert_eq!(new.original_text.as_deref(), Some("\n🦀 e\u{301}\nend"));
        assert_eq!((new.new_line, new.end_new_line), (Some(8), Some(10)));
        assert_eq!(new.revision.as_ref(), Some(&diff.revision));
    }

    #[test]
    fn rejects_missing_mixed_and_discontinuous_ranges() {
        let mut diff = fixture();
        let start = pos(0, Old);
        for end in [
            pos(4, New),
            pos(2, Old),
            pos(3, Old),
            pos(usize::MAX, Old),
            Position { file: 1, ..start },
            Position { hunk: 1, ..start },
        ] {
            assert!(start.anchor_to(end, &diff).is_none());
        }
        diff.files[0].hunks[0].lines[4].old_line = Some(9);
        assert!(start.anchor_to(pos(4, Old), &diff).is_none());
        let single = start.anchor_to(start, &diff).unwrap();
        assert_eq!(single.end_old_line, None);
        assert_eq!(single.original_text.as_deref(), Some(""));
    }

    #[test]
    fn selectable_lines_reject_metadata_and_missing_sides() {
        let diff = fixture();
        assert_eq!(Position::for_line(&diff, 0, 0, 0, Old), Some(pos(0, Old)));
        assert_eq!(Position::for_line(&diff, 0, 0, 0, New), Some(pos(0, New)));
        assert_eq!(Position::for_line(&diff, 0, 0, 1, Old), Some(pos(1, Old)));
        assert!(Position::for_line(&diff, 0, 0, 1, New).is_none());
        assert!(Position::for_line(&diff, 0, 0, 2, Old).is_none());
        assert!(Position::for_line(&diff, 0, 0, 2, New).is_none());
        assert!(Position::for_line(&diff, 0, 0, 3, Old).is_none());
        assert_eq!(Position::for_line(&diff, 0, 0, 3, New), Some(pos(3, New)));
        assert!(Position::for_line(&diff, 0, 0, 5, Old).is_none());
        assert!(Position::for_line(&diff, 1, 0, 0, Old).is_none());
    }

    #[test]
    fn keyboard_cursor_walks_lines_once_and_lands_on_a_clickable_side() {
        let diff = fixture();
        // Line order: context (5/8), delete (6), meta (skipped), add (9),
        // context (7/10). The cursor rests on the new side when it exists.
        assert_eq!(
            step_line(&diff, pos(0, Old), 1),
            Some(pos(1, Old)),
            "a context line is one step"
        );
        assert_eq!(step_line(&diff, pos(1, Old), 1), Some(pos(3, New)));
        assert_eq!(step_line(&diff, pos(3, New), 1), Some(pos(4, New)));
        assert_eq!(
            step_line(&diff, pos(4, New), 1),
            None,
            "no line after the last"
        );
        assert_eq!(
            step_line(&diff, pos(0, New), -1),
            None,
            "no line before the first"
        );
        assert_eq!(step_line(&diff, pos(3, New), -1), Some(pos(1, Old)));
        assert_eq!(step_line(&diff, pos(4, New), -2), Some(pos(1, Old)));
    }

    #[test]
    fn extension_walk_stays_in_the_hunk_and_on_one_side() {
        let diff = fixture();
        assert_eq!(step_line_side(&diff, pos(0, Old), 1), Some(pos(1, Old)));
        assert_eq!(
            step_line_side(&diff, pos(1, Old), 1),
            Some(pos(4, Old)),
            "skips the addition that has no old side"
        );
        assert_eq!(
            step_line_side(&diff, pos(0, New), 1),
            Some(pos(3, New)),
            "skips the deletion that has no new side"
        );
        assert_eq!(step_line_side(&diff, pos(3, New), 1), Some(pos(4, New)));
        assert_eq!(step_line_side(&diff, pos(4, New), -1), Some(pos(3, New)));
        // Old lines 6 and 7 stay contiguous through the meta and added lines,
        // so the extension is valid.
        assert_eq!(step_line_side(&diff, pos(4, Old), -1), Some(pos(1, Old)));
    }

    #[test]
    fn first_lines_skip_metadata_for_hunk_and_file_jumps() {
        let mut diff = fixture();
        assert_eq!(first_line_of_hunk(&diff, 0, 0), Some(pos(0, New)));
        assert_eq!(first_line_of_file(&diff, 0), Some(pos(0, New)));
        assert_eq!(first_line_of_file(&diff, 1), None);
        // A hunk that opens on meta lines still finds its first line.
        diff.files[0].hunks[0].lines[0].kind = DiffLineType::Meta;
        assert_eq!(first_line_of_hunk(&diff, 0, 0), Some(pos(1, Old)));
    }

    #[test]
    fn selection_extends_only_same_side_and_reports_source_range() {
        let diff = fixture();
        let start = Selection::single(pos(1, Old));
        assert!(start.extend(pos(3, New)).is_none());
        assert!(start.extend(pos(1, New)).is_none());
        let range = start.extend(pos(4, Old)).unwrap();
        assert_eq!(range.anchor(), pos(1, Old));
        assert_eq!(range.focus(), pos(4, Old));
        assert!(range.contains(pos(1, Old)));
        assert!(range.contains(pos(2, Old)));
        assert!(range.contains(pos(4, Old)));
        assert!(!range.contains(pos(3, New)));
        assert!(!range.contains(pos(4, New)));
        let anchor = range.anchor_to(&diff).unwrap();
        assert_eq!(anchor.original_text.as_deref(), Some("\tcafé  \nend"));

        // Extending over discontinuous old numbering is rejected by anchor_to.
        let mut broken = fixture();
        broken.files[0].hunks[0].lines[4].old_line = Some(9);
        assert!(
            start
                .extend(pos(4, Old))
                .unwrap()
                .anchor_to(&broken)
                .is_none()
        );
    }
}
