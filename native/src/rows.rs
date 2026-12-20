//! Virtual rows refer to one immutable diff. Never duplicate the source text.
use crate::wire::{DiffLineType, DiffResponse};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Row {
    File {
        file: usize,
    },
    Hunk {
        file: usize,
        hunk: usize,
    },
    Line {
        file: usize,
        hunk: usize,
        left: Option<usize>,
        right: Option<usize>,
    },
}

impl Row {
    pub fn file(self) -> usize {
        match self {
            Row::File { file } | Row::Hunk { file, .. } | Row::Line { file, .. } => file,
        }
    }

    /// A split replacement pair: both sides present with different line
    /// indexes. It stands for two unified rows, so an anchor on it is
    /// ambiguous without a side.
    pub fn replacement_pair(self) -> bool {
        matches!(self, Row::Line { left: Some(l), right: Some(r), .. } if l != r)
    }
}

pub fn index(diff: &DiffResponse, split: bool) -> Vec<Row> {
    index_view(diff, split, None)
}

/// Index every file, or only `only_file` for single-file review.
///
/// The `file` index always refers to the entry in `diff.files`, so paint and
/// highlight lookups keep working when the view shows one selected file.
pub fn index_view(diff: &DiffResponse, split: bool, only_file: Option<usize>) -> Vec<Row> {
    use DiffLineType::{Add, Delete};
    let mut rows = Vec::new();
    for (file, entry) in diff.files.iter().enumerate() {
        if only_file.is_some_and(|selected| selected != file) {
            continue;
        }
        rows.push(Row::File { file });
        for (hunk, block) in entry.hunks.iter().enumerate() {
            rows.push(Row::Hunk { file, hunk });
            let lines = &block.lines;
            let mut i = 0;
            while i < lines.len() {
                let kind = lines[i].kind;
                if !split || kind != Delete {
                    rows.push(Row::Line {
                        file,
                        hunk,
                        left: (kind != Add).then_some(i),
                        right: (kind != Delete).then_some(i),
                    });
                    i += 1;
                    continue;
                }
                // Pair only a deletion run and its immediately following additions.
                let start = i;
                while i < lines.len() && lines[i].kind == Delete {
                    i += 1;
                }
                let middle = i;
                while i < lines.len() && lines[i].kind == Add {
                    i += 1;
                }
                for n in 0..(middle - start).max(i - middle) {
                    rows.push(Row::Line {
                        file,
                        hunk,
                        left: (start + n < middle).then_some(start + n),
                        right: (middle + n < i).then_some(middle + n),
                    });
                }
            }
        }
    }
    rows
}

/// Which side of a split replacement pair an anchor refers to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnchorSide {
    Left,
    Right,
}

/// Resolve an anchor row without a remembered side: a split pair keeps the
/// old-text (top) row of the pair, everything else matches its own side.
pub fn matching_row(rows: &[Row], old: Row) -> Option<usize> {
    matching_row_side(rows, old, None)
}

/// Resolve an anchor row in a rebuilt view.
///
/// One split replacement pair stands for two unified rows: the deleted line
/// first, then the added line. `side` says which of the two keeps the anchor
/// when a pair resolves into separate rows; without a hint the first
/// (old-text) row keeps it, so the round trip stays on the row that was at
/// the top of the viewport. Every other shape resolves by its own side.
pub fn matching_row_side(rows: &[Row], old: Row, side: Option<AnchorSide>) -> Option<usize> {
    rows.iter().position(|&row| match (old, row) {
        (
            Row::Line {
                file,
                hunk,
                left,
                right,
            },
            Row::Line {
                file: f,
                hunk: h,
                left: l,
                right: r,
            },
        ) => {
            file == f
                && hunk == h
                && match (left, right, side) {
                    (Some(old_left), Some(_), Some(AnchorSide::Left)) => l == Some(old_left),
                    (Some(_), Some(old_right), Some(AnchorSide::Right)) => r == Some(old_right),
                    // A pair with no remembered side keeps the top line of the
                    // pair, which is the old-text row in the unified view.
                    (Some(old_left), Some(_), None) => l == Some(old_left),
                    (None, Some(old_right), _) => r == Some(old_right),
                    (Some(old_left), None, _) => l == Some(old_left),
                    (None, None, _) => false,
                }
        }
        _ => row == old,
    })
}

/// Position of a file header row in the current view.
pub fn file_row(rows: &[Row], file: usize) -> Option<usize> {
    rows.iter().position(|row| *row == Row::File { file })
}

/// Next hunk header strictly after `from`.
pub fn next_hunk_row(rows: &[Row], from: usize) -> Option<usize> {
    rows.iter()
        .enumerate()
        .skip(from.saturating_add(1))
        .find(|(_, row)| matches!(row, Row::Hunk { .. }))
        .map(|(ix, _)| ix)
}

/// Previous hunk header strictly before `from`.
pub fn previous_hunk_row(rows: &[Row], from: usize) -> Option<usize> {
    rows.iter()
        .enumerate()
        .take(from)
        .rev()
        .find(|(_, row)| matches!(row, Row::Hunk { .. }))
        .map(|(ix, _)| ix)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample() -> DiffResponse {
        let raw = include_str!("../../scripts/gpui/contracts/worktree-diff.json");
        let json: serde_json::Value = serde_json::from_str(raw).unwrap();
        serde_json::from_value(json["steps"][0]["response"]["body"].clone()).unwrap()
    }

    fn line(left: Option<usize>, right: Option<usize>) -> Row {
        Row::Line {
            file: 0,
            hunk: 0,
            left,
            right,
        }
    }

    #[test]
    fn contract_order_and_side_mapping() {
        let diff = sample();
        let unified = index(&diff, false);
        assert_eq!(
            unified,
            [
                Row::File { file: 0 },
                Row::Hunk { file: 0, hunk: 0 },
                line(Some(0), Some(0)),
                line(Some(1), None),
                line(None, Some(2)),
                line(Some(3), Some(3))
            ]
        );
        let split = index(&diff, true);
        assert_eq!(split[3], line(Some(1), Some(2)));
        assert_eq!(matching_row(&split, unified[3]), Some(3));
        assert_eq!(matching_row(&split, unified[4]), Some(3));
        // A pair resolves to the old-text row first; a remembered side picks
        // the other one so anchors survive unified → split → unified.
        assert_eq!(matching_row(&unified, split[3]), Some(3));
        assert_eq!(
            matching_row_side(&unified, split[3], Some(AnchorSide::Left)),
            Some(3)
        );
        assert_eq!(
            matching_row_side(&unified, split[3], Some(AnchorSide::Right)),
            Some(4)
        );
    }

    #[test]
    fn uneven_replacement_deleted_run_and_meta_anchors_resolve_per_side() {
        // Old lines 2 and 3 are replaced by one addition, so the pair is
        // uneven: unified lists both deletions, split pairs only the first.
        let unified = vec![
            Row::File { file: 0 },
            Row::Hunk { file: 0, hunk: 0 },
            line(Some(0), Some(0)),
            line(Some(1), None),
            line(Some(2), None),
            line(None, Some(3)),
            line(Some(4), Some(4)),
        ];
        let split = vec![
            Row::File { file: 0 },
            Row::Hunk { file: 0, hunk: 0 },
            line(Some(0), Some(0)),
            line(Some(1), Some(3)),
            line(Some(2), None),
            line(Some(4), Some(4)),
        ];
        // The deleted and the added line of the pair both return to
        // themselves after unified → split → unified.
        for (side_ix, side) in [(3, AnchorSide::Left), (5, AnchorSide::Right)] {
            let pair_ix = matching_row(&split, unified[side_ix]).unwrap();
            assert_eq!(pair_ix, 3);
            assert_eq!(
                matching_row_side(&unified, split[pair_ix], Some(side)),
                Some(side_ix)
            );
        }
        // The delete beyond the pair keeps its shape, and meta anchors are
        // unambiguous.
        assert_eq!(matching_row(&split, unified[4]), Some(4));
        assert_eq!(matching_row(&unified, split[4]), Some(4));
        assert_eq!(matching_row(&split, unified[6]), Some(5));
        assert_eq!(matching_row(&unified, split[5]), Some(6));
    }

    #[test]
    fn gaps_meta_and_files_without_hunks_survive() {
        let mut diff = sample();
        let lines = &mut diff.files[0].hunks[0].lines;
        lines.insert(1, lines[1].clone());
        lines[4].kind = DiffLineType::Meta;
        let mut binary = diff.files[0].clone();
        binary.hunks.clear();
        diff.files.push(binary);
        assert_eq!(
            &index(&diff, true)[3..],
            &[
                line(Some(1), Some(3)),
                line(Some(2), None),
                line(Some(4), Some(4)),
                Row::File { file: 1 }
            ]
        );
        let lines = &mut diff.files[0].hunks[0].lines;
        lines[2].kind = DiffLineType::Add;
        assert_eq!(index(&diff, true)[4], line(None, Some(3)));
    }

    #[test]
    fn meta_lines_stay_one_paired_row_without_renumbering() {
        let mut diff = sample();
        let lines = &mut diff.files[0].hunks[0].lines;
        // A meta line between the changes keeps its line index and the paired
        // left/right shape in both layouts: paint renders it full width once,
        // and anchors from before the meta line keep resolving.
        lines.push(crate::wire::DiffLine {
            kind: DiffLineType::Meta,
            text: "@@ meta".into(),
            old_line: None,
            new_line: None,
        });
        for split in [true, false] {
            let rows = index(&diff, split);
            assert_eq!(
                rows.last().copied(),
                Some(Row::Line {
                    file: 0,
                    hunk: 0,
                    left: Some(4),
                    right: Some(4),
                })
            );
        }
        // Selection anchors on earlier lines are unaffected by the meta row.
        let without_meta = index(&diff, true);
        assert_eq!(matching_row(&without_meta, line(Some(0), Some(0))), Some(2));
    }

    #[test]
    fn single_file_view_keeps_original_file_index() {
        let mut diff = sample();
        let mut second = diff.files[0].clone();
        second.id = "f2".into();
        second.new_path = "b.ts".into();
        diff.files.push(second);
        let rows = index_view(&diff, true, Some(1));
        assert_eq!(rows[0], Row::File { file: 1 });
        assert_eq!(rows[1], Row::Hunk { file: 1, hunk: 0 });
        assert!(rows.iter().all(|row| row.file() == 1));
        assert_eq!(rows.len(), 5);
        assert!(index_view(&diff, true, Some(5)).is_empty());
    }

    #[test]
    fn hunk_and_file_navigation_finds_neighbours() {
        let rows = vec![
            Row::File { file: 0 },
            Row::Hunk { file: 0, hunk: 0 },
            line(Some(0), Some(0)),
            Row::Hunk { file: 0, hunk: 1 },
            Row::File { file: 1 },
            Row::Hunk { file: 1, hunk: 0 },
            Row::Hunk { file: 1, hunk: 1 },
        ];
        assert_eq!(file_row(&rows, 1), Some(4));
        assert_eq!(file_row(&rows, 2), None);
        assert_eq!(next_hunk_row(&rows, 0), Some(1));
        assert_eq!(next_hunk_row(&rows, 1), Some(3));
        assert_eq!(next_hunk_row(&rows, 3), Some(5));
        assert_eq!(next_hunk_row(&rows, 6), None);
        assert_eq!(previous_hunk_row(&rows, 6), Some(5));
        assert_eq!(previous_hunk_row(&rows, 5), Some(3));
        assert_eq!(previous_hunk_row(&rows, 3), Some(1));
        assert_eq!(previous_hunk_row(&rows, 0), None);
    }
}
