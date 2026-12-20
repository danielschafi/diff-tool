//! Pure review row index over the wire diff: no UI, no transport.
//!
//! [`index`] flattens a [`DiffResponse`] into a linear [`Row`] list whose
//! indices point at the actual wire files, hunks and hunk lines, so the row
//! list can be rebuilt or re-laid-out without losing the underlying anchor.
//!
//! Two layouts:
//! - unified (`split = false`): hunks lines in original wire order, context
//!   and meta rows covering both sides, deletes left-only, adds right-only.
//! - split (`split = true`): contiguous replacement blocks (a delete run
//!   followed by an add run) are paired line by line, with the leftovers
//!   surfacing as one-sided rows (gaps) on the longer side.
//!
//! [`matching_row`] maps a row built under one layout to its position in a
//! row list built under the other, resolving through the actual line numbers
//! stored on the wire lines so the side (old vs new) is preserved.

use crate::wire::{DiffLine, DiffLineType, DiffResponse};

/// One selectable row of the review surface, indexing the wire payload.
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

/// Build the row list for `diff` in the requested layout.
pub fn index(diff: &DiffResponse, split: bool) -> Vec<Row> {
    let mut rows = Vec::new();
    for (file, f) in diff.files.iter().enumerate() {
        rows.push(Row::File { file });
        for (hunk, h) in f.hunks.iter().enumerate() {
            rows.push(Row::Hunk { file, hunk });
            if split {
                rows.extend(split_rows(file, hunk, &h.lines));
            } else {
                rows.extend(unified_rows(file, hunk, &h.lines));
            }
        }
    }
    rows
}

/// Original wire order: context/meta cover both sides, deletes left, adds right.
fn unified_rows(file: usize, hunk: usize, lines: &[DiffLine]) -> Vec<Row> {
    lines
        .iter()
        .enumerate()
        .map(|(line, l)| Row::Line {
            file,
            hunk,
            left: left_of(l, line),
            right: right_of(l, line),
        })
        .collect()
}

/// Paired replacement layout: delete/add runs aligned line by line, extra
/// lines of the longer run become one-sided rows (gaps) on their own side.
fn split_rows(file: usize, hunk: usize, lines: &[DiffLine]) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        match lines[i].kind {
            DiffLineType::Delete => {
                let start = i;
                while i < lines.len() && lines[i].kind == DiffLineType::Delete {
                    i += 1;
                }
                let deletes: Vec<usize> = (start..i).collect();
                let adds: Vec<usize> = lines
                    .iter()
                    .skip(i)
                    .take_while(|l| l.kind == DiffLineType::Add)
                    .enumerate()
                    .map(|(k, _)| i + k)
                    .collect();
                i += adds.len();
                pair_block(file, hunk, &deletes, &adds, &mut rows);
            }
            _ => {
                let l = &lines[i];
                rows.push(Row::Line {
                    file,
                    hunk,
                    left: left_of(l, i),
                    right: right_of(l, i),
                });
                i += 1;
            }
        }
    }
    rows
}

/// Interleave one delete run with one add run; leftovers stay one-sided.
fn pair_block(file: usize, hunk: usize, deletes: &[usize], adds: &[usize], rows: &mut Vec<Row>) {
    let paired = deletes.len().min(adds.len());
    for k in 0..paired {
        rows.push(Row::Line {
            file,
            hunk,
            left: Some(deletes[k]),
            right: Some(adds[k]),
        });
    }
    for &d in &deletes[paired..] {
        rows.push(Row::Line {
            file,
            hunk,
            left: Some(d),
            right: None,
        });
    }
    for &a in &adds[paired..] {
        rows.push(Row::Line {
            file,
            hunk,
            left: None,
            right: Some(a),
        });
    }
}

fn left_of(line: &DiffLine, idx: usize) -> Option<usize> {
    match line.kind {
        DiffLineType::Context | DiffLineType::Meta => Some(idx),
        DiffLineType::Delete => Some(idx),
        DiffLineType::Add => None,
    }
}

fn right_of(line: &DiffLine, idx: usize) -> Option<usize> {
    match line.kind {
        DiffLineType::Context | DiffLineType::Meta => Some(idx),
        DiffLineType::Delete => None,
        DiffLineType::Add => Some(idx),
    }
}

/// Locate `old` (from a differently laid-out row list) inside `rows`.
///
/// File and hunk rows match by index directly. Line rows are resolved through
/// the actual line numbers carried on the wire lines, and the side the old row
/// anchored on is preserved: a right-anchored row stays right-anchored.
pub fn matching_row(rows: &[Row], old: Row) -> Option<usize> {
    match old {
        Row::File { file } => rows
            .iter()
            .position(|r| matches!(r, Row::File { file: f } if *f == file)),
        Row::Hunk { file, hunk } => rows
            .iter()
            .position(|r| matches!(r, Row::Hunk { file: f, hunk: h } if *f == file && *h == hunk)),
        Row::Line {
            file,
            hunk,
            left,
            right,
        } => match (left, right) {
            (_, Some(right)) => match_on_side(rows, file, hunk, right, true),
            (Some(left), None) => match_on_side(rows, file, hunk, left, false),
            (None, None) => None,
        },
    }
}

/// Find a row in the same file and hunk anchored on the requested side.
fn match_on_side(
    rows: &[Row],
    file: usize,
    hunk: usize,
    key: usize,
    on_right: bool,
) -> Option<usize> {
    rows.iter().position(|r| match r {
        Row::Line {
            file: f,
            hunk: h,
            left,
            right,
        } if *f == file && *h == hunk => {
            let side = if on_right { right } else { left };
            *side == Some(key)
        }
        _ => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{DiffFile, DiffHunk, DiffLine, DiffLineType, DiffSource, FileStatus};

    fn line(kind: DiffLineType, text: &str, old: Option<u32>, new: Option<u32>) -> DiffLine {
        DiffLine {
            kind,
            text: text.to_string(),
            old_line: old,
            new_line: new,
        }
    }

    fn hunk(lines: Vec<DiffLine>) -> DiffHunk {
        DiffHunk {
            header: "@@ -1,3 +1,3 @@".into(),
            old_start: 1,
            new_start: 1,
            lines,
        }
    }

    fn file(id: &str, hunks: Vec<DiffHunk>) -> DiffFile {
        DiffFile {
            id: id.into(),
            submodule_path: None,
            old_path: id.into(),
            new_path: id.into(),
            status: FileStatus::Modified,
            additions: 1,
            deletions: 1,
            hunks,
        }
    }

    fn diff(files: Vec<DiffFile>) -> DiffResponse {
        DiffResponse {
            id: "d1".into(),
            revision: "rev".into(),
            source: DiffSource::Worktree,
            label: "Current worktree".into(),
            base: "base".into(),
            target: "target".into(),
            summary: crate::wire::DiffSummary {
                files: files.len() as u32,
                additions: 0,
                deletions: 0,
            },
            files,
        }
    }

    /// Uneven replacement: 2 deletes followed by 1 add.
    fn uneven_file() -> DiffFile {
        file(
            "a.ts",
            vec![hunk(vec![
                line(DiffLineType::Context, "ctx", Some(1), Some(1)),
                line(DiffLineType::Delete, "del-1", Some(2), None),
                line(DiffLineType::Delete, "del-2", Some(3), None),
                line(DiffLineType::Add, "add-1", None, Some(2)),
                line(DiffLineType::Context, "end", Some(4), Some(3)),
            ])],
        )
    }

    #[test]
    fn contract_example_worktree_diff() {
        let raw = include_str!("../../scripts/gpui/contracts/worktree-diff.json");
        let parsed: serde_json::Value = serde_json::from_str(raw).unwrap();
        let body = &parsed["steps"][0]["response"]["body"];
        let diff: DiffResponse = serde_json::from_value(body.clone()).unwrap();

        let rows = index(&diff, false);
        assert_eq!(
            rows,
            vec![
                Row::File { file: 0 },
                Row::Hunk { file: 0, hunk: 0 },
                Row::Line {
                    file: 0,
                    hunk: 0,
                    left: Some(0),
                    right: Some(0)
                },
                Row::Line {
                    file: 0,
                    hunk: 0,
                    left: Some(1),
                    right: None
                },
                Row::Line {
                    file: 0,
                    hunk: 0,
                    left: None,
                    right: Some(2)
                },
                Row::Line {
                    file: 0,
                    hunk: 0,
                    left: Some(3),
                    right: Some(3)
                },
            ]
        );
        // Split pairs the 1:1 replacement block into one both-sides row.
        assert_eq!(
            index(&diff, true),
            vec![
                Row::File { file: 0 },
                Row::Hunk { file: 0, hunk: 0 },
                Row::Line {
                    file: 0,
                    hunk: 0,
                    left: Some(0),
                    right: Some(0)
                },
                Row::Line {
                    file: 0,
                    hunk: 0,
                    left: Some(1),
                    right: Some(2)
                },
                Row::Line {
                    file: 0,
                    hunk: 0,
                    left: Some(3),
                    right: Some(3)
                },
            ]
        );
    }

    #[test]
    fn includes_empty_files() {
        let d = diff(vec![file("empty.ts", vec![]), uneven_file()]);
        let rows = index(&d, false);
        assert_eq!(rows[0], Row::File { file: 0 });
        assert_eq!(rows[1], Row::File { file: 1 });
        assert!(matches!(rows[2], Row::Hunk { file: 1, hunk: 0 }));
    }

    #[test]
    fn unified_preserves_original_order() {
        let d = diff(vec![uneven_file()]);
        let rows = index(&d, false);
        let kinds: Vec<(Option<usize>, Option<usize>)> = rows[2..]
            .iter()
            .map(|r| match r {
                Row::Line { left, right, .. } => (*left, *right),
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(
            kinds,
            vec![
                (Some(0), Some(0)),
                (Some(1), None),
                (Some(2), None),
                (None, Some(3)),
                (Some(4), Some(4)),
            ]
        );
    }

    #[test]
    fn split_pairs_replacement_and_leaves_gap() {
        let d = diff(vec![uneven_file()]);
        let rows = index(&d, true);
        let kinds: Vec<(Option<usize>, Option<usize>)> = rows[2..]
            .iter()
            .map(|r| match r {
                Row::Line { left, right, .. } => (*left, *right),
                _ => unreachable!(),
            })
            .collect();
        // del-1 pairs add-1; del-2 has no counterpart -> left-only gap row.
        assert_eq!(
            kinds,
            vec![
                (Some(0), Some(0)),
                (Some(1), Some(3)),
                (Some(2), None),
                (Some(4), Some(4)),
            ]
        );
    }

    #[test]
    fn meta_covers_both_sides_like_context() {
        let d = diff(vec![file(
            "m",
            vec![hunk(vec![line(
                DiffLineType::Meta,
                "old mode 100644",
                Some(1),
                Some(1),
            )])],
        )]);
        let rows = index(&d, false);
        assert_eq!(
            rows.last(),
            Some(&Row::Line {
                file: 0,
                hunk: 0,
                left: Some(0),
                right: Some(0)
            })
        );
    }

    #[test]
    fn matching_row_resolves_across_layouts() {
        let d = diff(vec![uneven_file()]);
        let unified = index(&d, false);
        let split = index(&d, true);

        // del-1 (left-anchored) keeps its side: it pairs with add-1 in split.
        let del_left = Row::Line {
            file: 0,
            hunk: 0,
            left: Some(1),
            right: None,
        };
        let at = matching_row(&split, del_left).unwrap();
        assert_eq!(
            split[at],
            Row::Line {
                file: 0,
                hunk: 0,
                left: Some(1),
                right: Some(3)
            }
        );
        // Round-trip resolves to the same actual line (add-1's wire index).
        let back = matching_row(&unified, split[at]).unwrap();
        assert_eq!(
            unified[back],
            Row::Line {
                file: 0,
                hunk: 0,
                left: None,
                right: Some(3)
            }
        );

        // add-1 (right-anchored) also round-trips.
        let add_right = Row::Line {
            file: 0,
            hunk: 0,
            left: None,
            right: Some(3),
        };
        let at = matching_row(&unified, add_right).unwrap();
        assert_eq!(
            unified[at],
            Row::Line {
                file: 0,
                hunk: 0,
                left: None,
                right: Some(3)
            }
        );
        let at = matching_row(&split, unified[at]).unwrap();
        assert_eq!(
            split[at],
            Row::Line {
                file: 0,
                hunk: 0,
                left: Some(1),
                right: Some(3)
            }
        );

        // A left-only gap row from the uneven block stays left-only.
        let gap = Row::Line {
            file: 0,
            hunk: 0,
            left: Some(2),
            right: None,
        };
        let at = matching_row(&unified, gap).unwrap();
        assert_eq!(
            unified[at],
            Row::Line {
                file: 0,
                hunk: 0,
                left: Some(2),
                right: None
            }
        );

        // Context row matches itself in the other layout.
        let ctx = Row::Line {
            file: 0,
            hunk: 0,
            left: Some(0),
            right: Some(0),
        };
        assert_eq!(matching_row(&split, ctx).unwrap(), 2);

        // File and hunk anchors resolve directly.
        assert_eq!(matching_row(&split, Row::File { file: 0 }).unwrap(), 0);
        assert_eq!(
            matching_row(&split, Row::Hunk { file: 0, hunk: 0 }).unwrap(),
            1
        );

        // Unknown anchor yields None.
        assert_eq!(matching_row(&split, Row::File { file: 7 }), None);
        assert_eq!(
            matching_row(
                &split,
                Row::Line {
                    file: 0,
                    hunk: 0,
                    left: None,
                    right: Some(9)
                }
            ),
            None
        );
    }
}
