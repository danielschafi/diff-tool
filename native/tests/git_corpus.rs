use DiffLineType::{Add, Context, Delete, Meta};
use FileStatus::{Added, Binary, Deleted, Modified, Renamed};
use diff_tool_native::rows::{Row, index};
use diff_tool_native::wire::{DiffLineType, DiffResponse, DiffSource, FileStatus};

fn replay(json: &str, counts: (u32, u32, u32)) -> DiffResponse {
    let diff: DiffResponse = serde_json::from_str(json).unwrap();
    assert_eq!(diff.source, DiffSource::Worktree);
    let summary = &diff.summary;
    assert_eq!(
        (summary.files, summary.additions, summary.deletions),
        counts
    );
    assert_eq!(diff.files.len(), counts.0 as usize);
    diff
}

fn line(file: usize, left: Option<usize>, right: Option<usize>) -> Row {
    Row::Line {
        file,
        hunk: 0,
        left,
        right,
    }
}

#[test]
fn clean_worktree_has_no_headers_or_lines() {
    let diff = replay(include_str!("fixtures/git/empty.json"), (0, 0, 0));
    assert_eq!(diff.base, diff.target);
    for split in [false, true] {
        assert!(index(&diff, split).is_empty());
    }
}

#[test]
fn mixed_worktree_preserves_file_metadata_and_numbered_sides() {
    let diff = replay(include_str!("fixtures/git/mixed.json"), (6, 4, 2));
    let expected = [
        ("data.bin", "data.bin", Binary, 0, 0, None),
        ("gone.txt", "gone.txt", Deleted, 0, 1, Some((1, 0))),
        ("new file.txt", "new file.txt", Added, 1, 0, Some((0, 1))),
        ("old.txt", "renamed.txt", Renamed, 0, 0, None),
        ("staged.txt", "staged.txt", Added, 1, 0, Some((0, 1))),
        ("tracked.txt", "tracked.txt", Modified, 2, 1, Some((1, 1))),
    ];
    for (file, (old, new, status, adds, deletes, starts)) in diff.files.iter().zip(expected) {
        assert_eq!(file.old_path, old);
        assert_eq!(file.new_path, new);
        assert_eq!(file.submodule_path, None);
        assert_eq!(
            (file.status, file.additions, file.deletions),
            (status, adds, deletes)
        );
        assert_eq!(file.hunks.len(), usize::from(starts.is_some()));
        assert_eq!(
            file.hunks.first().map(|h| (h.old_start, h.new_start)),
            starts
        );
    }

    let lines: Vec<_> = diff
        .files
        .iter()
        .flat_map(|f| &f.hunks)
        .flat_map(|h| &h.lines)
        .map(|l| (l.kind, l.text.as_str(), l.old_line, l.new_line))
        .collect();
    assert_eq!(
        lines,
        [
            (Delete, "removed", Some(1), None),
            (Add, "untracked", None, Some(1)),
            (Meta, "\\ No newline at end of file", None, None),
            (Add, "staged", None, Some(1)),
            (Context, "start", Some(1), Some(1)),
            (Delete, "before", Some(2), None),
            (Add, "after", None, Some(2)),
            (Add, "extra", None, Some(3)),
            (Context, "end", Some(3), Some(4)),
        ]
    );

    for split in [false, true] {
        let mut rows = vec![
            Row::File { file: 0 },
            Row::File { file: 1 },
            Row::Hunk { file: 1, hunk: 0 },
            line(1, Some(0), None),
            Row::File { file: 2 },
            Row::Hunk { file: 2, hunk: 0 },
            line(2, None, Some(0)),
            line(2, Some(1), Some(1)),
            Row::File { file: 3 },
            Row::File { file: 4 },
            Row::Hunk { file: 4, hunk: 0 },
            line(4, None, Some(0)),
            Row::File { file: 5 },
            Row::Hunk { file: 5, hunk: 0 },
            line(5, Some(0), Some(0)),
        ];
        if split {
            rows.push(line(5, Some(1), Some(2)));
        } else {
            rows.extend([line(5, Some(1), None), line(5, None, Some(2))]);
        }
        rows.extend([line(5, None, Some(3)), line(5, Some(4), Some(4))]);
        assert_eq!(index(&diff, split), rows, "split={split}");
    }
}

#[test]
fn dirty_submodule_uses_root_relative_paths_and_pairs_replacement() {
    let diff = replay(include_str!("fixtures/git/submodule.json"), (1, 1, 1));
    let file = &diff.files[0];
    assert_eq!(file.submodule_path.as_deref(), Some("lib"));
    assert_eq!(file.old_path, "lib/file.txt");
    assert_eq!(file.new_path, "lib/file.txt");
    assert_eq!(
        (file.status, file.additions, file.deletions),
        (Modified, 1, 1)
    );
    let hunk = &file.hunks[0];
    assert_eq!(hunk.header, "@@ -1 +1 @@");
    let lines: Vec<_> = hunk
        .lines
        .iter()
        .map(|l| (l.kind, l.text.as_str(), l.old_line, l.new_line))
        .collect();
    assert_eq!(
        lines,
        [(Delete, "one", Some(1), None), (Add, "two", None, Some(1))]
    );

    let header = Row::File { file: 0 };
    let block = Row::Hunk { file: 0, hunk: 0 };
    assert_eq!(
        index(&diff, false),
        [
            header,
            block,
            line(0, Some(0), None),
            line(0, None, Some(1))
        ]
    );
    assert_eq!(
        index(&diff, true),
        [header, block, line(0, Some(0), Some(1))]
    );
}
