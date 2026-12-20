//! Resolve selections against source lines, never painted or truncated text.
use crate::wire::{Anchor, AnchorSide, DiffLine, DiffLineType, DiffResponse};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Position {
    pub file: usize,
    pub hunk: usize,
    pub line: usize,
    pub side: AnchorSide,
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
}
