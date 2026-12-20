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
}

pub fn index(diff: &DiffResponse, split: bool) -> Vec<Row> {
    use DiffLineType::{Add, Delete};
    let mut rows = Vec::new();
    for (file, entry) in diff.files.iter().enumerate() {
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

/// Preserve the selected side. For a paired row without a selection, prefer new code.
pub fn matching_row(rows: &[Row], old: Row) -> Option<usize> {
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
                && if right.is_some() {
                    right == r
                } else {
                    left.is_some() && left == l
                }
        }
        _ => row == old,
    })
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
        assert_eq!(matching_row(&unified, split[3]), Some(4));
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
}
